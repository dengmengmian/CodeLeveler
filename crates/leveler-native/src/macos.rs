//! macOS probes and the static AppleScript plans.
//!
//! Nothing here launches an application during discovery. Apple Events run
//! only when an explicitly approved action asks for one, and every read of
//! user content happens inside a static script reading a private file.

use std::path::Path;
use std::time::Duration;

use leveler_execution::{CommandRunner, ProcessRequest};
use tokio_util::sync::CancellationToken;

use crate::classify::{MailProbe, macos_mail};
use crate::discover::{CapabilityReport, DiscoveryReport, PermissionState, SystemToolReport};
use crate::model::{ActionId, ActionPlan, NativeError, ProviderId};
use crate::protocol::{Payload, write_private};

const MAIL_APP: &str = "/System/Applications/Mail.app";
const OSASCRIPT: &str = "/usr/bin/osascript";
const PGREP: &str = "/usr/bin/pgrep";

/// A static account probe. It reads the enabled accounts' email addresses;
/// addresses are identity, never a credential. It runs only while Mail is
/// already running and automation permission is already granted.
const ACCOUNT_PROBE: &str = r#"
tell application "Mail"
	set oldDelims to AppleScript's text item delimiters
	set AppleScript's text item delimiters to ","
	set outList to {}
	repeat with acct in every account
		try
			if enabled of acct is true then
				set end of outList to (email addresses of acct) as text
			end if
		end try
	end repeat
	set AppleScript's text item delimiters to linefeed
	set outputText to outList as text
	set AppleScript's text item delimiters to oldDelims
	return outputText
end tell
"#;

const DRAFT_SCRIPT: &str = r#"
on run argv
	if (count of argv) is not 1 then error "payload directory missing" number 2
	set folderPath to item 1 of argv
	set toAddress to my readField(folderPath, "to.txt")
	set fromAddress to my readField(folderPath, "from.txt")
	set subjectText to my readField(folderPath, "subject.txt")
	set bodyText to my readField(folderPath, "body.txt")
	tell application "Mail"
		set draftMessage to make new outgoing message with properties {subject:subjectText, content:bodyText, visible:false}
		tell draftMessage
			if fromAddress is not "" then
				set sender to fromAddress
				if (sender as string) is not fromAddress then error "SENDER_NOT_AVAILABLE" number 5001
			end if
			make new to recipient at end of to recipients with properties {address:toAddress}
			save
		end tell
	end tell
	return "DRAFT_CREATED"
end run

on readField(folderPath, fileName)
	set filePath to folderPath & "/" & fileName
	try
		return read (POSIX file filePath) as «class utf8»
	on error number -39
		return ""
	end try
end readField
"#;

const COMPOSE_SCRIPT: &str = r#"
on run argv
	if (count of argv) is not 1 then error "payload directory missing" number 2
	set folderPath to item 1 of argv
	set toAddress to my readField(folderPath, "to.txt")
	set fromAddress to my readField(folderPath, "from.txt")
	set subjectText to my readField(folderPath, "subject.txt")
	set bodyText to my readField(folderPath, "body.txt")
	tell application "Mail"
		set composeMessage to make new outgoing message with properties {subject:subjectText, content:bodyText, visible:true}
		tell composeMessage
			if fromAddress is not "" then
				set sender to fromAddress
				if (sender as string) is not fromAddress then error "SENDER_NOT_AVAILABLE" number 5001
			end if
			make new to recipient at end of to recipients with properties {address:toAddress}
		end tell
		activate
	end tell
	return "COMPOSE_OPENED"
end run

on readField(folderPath, fileName)
	set filePath to folderPath & "/" & fileName
	try
		return read (POSIX file filePath) as «class utf8»
	on error number -39
		return ""
	end try
end readField
"#;

const SEND_SCRIPT: &str = r#"
on run argv
	if (count of argv) is not 1 then error "payload directory missing" number 2
	set folderPath to item 1 of argv
	set toAddress to my readField(folderPath, "to.txt")
	set fromAddress to my readField(folderPath, "from.txt")
	set subjectText to my readField(folderPath, "subject.txt")
	set bodyText to my readField(folderPath, "body.txt")
	tell application "Mail"
		set sendMessage to make new outgoing message with properties {subject:subjectText, content:bodyText, visible:false}
		tell sendMessage
			if fromAddress is not "" then
				set sender to fromAddress
				if (sender as string) is not fromAddress then error "SENDER_NOT_AVAILABLE" number 5001
			end if
			make new to recipient at end of to recipients with properties {address:toAddress}
			send
		end tell
	end tell
	return "SEND_SUBMITTED"
end run

on readField(folderPath, fileName)
	set filePath to folderPath & "/" & fileName
	try
		return read (POSIX file filePath) as «class utf8»
	on error number -39
		return ""
	end try
end readField
"#;

/// Scan the newest 200 Sent messages. A match is a Sent record, not a delivery
/// receipt; a miss is not proof that nothing was sent.
const SENT_CHECK_SCRIPT: &str = r#"
on run argv
	if (count of argv) is not 1 then error "payload directory missing" number 2
	set folderPath to item 1 of argv
	set toAddress to my readField(folderPath, "to.txt")
	set subjectText to my readField(folderPath, "subject.txt")
	set foundCount to 0
	set scannedCount to 0
	tell application "Mail"
		set sentBox to sent mailbox
		set totalCount to count of messages of sentBox
		set scanLimit to 200
		if totalCount < scanLimit then set scanLimit to totalCount
		repeat with messageIndex from 1 to scanLimit
			set scannedCount to scannedCount + 1
			try
				set candidate to message messageIndex of sentBox
				if subject of candidate is subjectText then
					repeat with recipientRef in to recipients of candidate
						try
							ignoring case
								if (address of recipientRef as string) is toAddress then
									set foundCount to foundCount + 1
									exit repeat
								end if
							end ignoring
						end try
					end repeat
				end if
			end try
		end repeat
	end tell
	return "SENT_FOUND " & foundCount & " SCANNED " & scannedCount & " TOTAL " & totalCount
end run

on readField(folderPath, fileName)
	set filePath to folderPath & "/" & fileName
	try
		return read (POSIX file filePath) as «class utf8»
	on error number -39
		return ""
	end try
end readField
"#;

pub(super) async fn discover(runner: &CommandRunner) -> DiscoveryReport {
    let installed = Path::new(MAIL_APP).exists();
    let (permission, permission_detail) = match helper_automation_permission(false).await {
        Ok(pair) => pair,
        Err(error) => (PermissionState::Unknown, error),
    };
    let (running, running_error) = if installed {
        match run_probe(runner, PGREP, &["-x", "Mail"], Duration::from_secs(5)).await {
            Ok(output) => match output.exit_code {
                Some(0) => (Some(true), None),
                Some(1) => (Some(false), None),
                other => (
                    None,
                    Some(format!(
                        "pgrep exited with {other:?}: {}",
                        first_line(&output.stderr)
                    )),
                ),
            },
            Err(error) => (None, Some(error)),
        }
    } else {
        (Some(false), None)
    };

    let mut accounts = None;
    let mut probe_error = running_error;
    if installed && permission == PermissionState::Granted && running == Some(true) {
        match run_probe(
            runner,
            OSASCRIPT,
            &["-e", ACCOUNT_PROBE],
            Duration::from_secs(15),
        )
        .await
        {
            Ok(output) if output.exit_code == Some(0) => {
                let addresses = parse_accounts(&output.stdout);
                accounts = Some(addresses.len() as u32);
            }
            Ok(output) => {
                probe_error = Some(format!(
                    "the account probe exited with {:?}: {}",
                    output.exit_code,
                    first_line(&output.stderr)
                ))
            }
            Err(error) => probe_error = Some(error),
        }
    }

    let capability: CapabilityReport = macos_mail(&MailProbe {
        installed,
        install_path: MAIL_APP.to_string(),
        permission,
        permission_detail,
        running,
        accounts,
        probe_error,
    });

    let mut notes = vec![
        "Discovery never launches an application and never requests automation consent."
            .to_string(),
        "Apple Events authorization belongs to the process that hosts leveler (the terminal or \
         the desktop application), not to the osascript helper alone."
            .to_string(),
        "The macOS default mailto handler is not probed; `default_mail_handler: null` means \
         not reported, not that no handler is registered."
            .to_string(),
    ];
    if !installed {
        notes.push(format!("Apple Mail was not found at {MAIL_APP}"));
    }
    if permission == PermissionState::NotDetermined {
        notes.push(
            "The first approved action asks for Automation consent; nothing is sent before the \
             user grants it."
                .to_string(),
        );
    }

    DiscoveryReport {
        platform: "macos",
        supported: true,
        default_mail_handler: None,
        system_tools: system_tools(),
        capabilities: vec![capability],
        notes,
    }
}

/// Start Mail when an approved mail action needs it.
///
/// Discovery never launches an application, but a send action cannot execute
/// without its target. This runs only after the caller admitted the action;
/// it never asks for automation consent and never sends anything by itself.
pub(super) async fn ensure_mail_running(
    runner: &CommandRunner,
    cancellation: CancellationToken,
) -> Result<(), String> {
    if mail_is_running(runner).await == Some(true) {
        return Ok(());
    }
    let mut request = ProcessRequest::new(
        "/usr/bin/open",
        vec!["-g".to_string(), "-a".to_string(), MAIL_APP.to_string()],
        std::env::temp_dir(),
    );
    request.timeout = Duration::from_secs(20);
    request.max_output_bytes = 16 * 1024;
    runner
        .run(request, cancellation.clone())
        .await
        .map_err(|error| format!("could not start Apple Mail: {error}"))?;
    for _ in 0..60 {
        if cancellation.is_cancelled() {
            return Err("the mail action was cancelled before Mail started".into());
        }
        if mail_is_running(runner).await == Some(true) {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Err("Apple Mail did not start within 15 seconds".into())
}

async fn mail_is_running(runner: &CommandRunner) -> Option<bool> {
    match run_probe(runner, PGREP, &["-x", "Mail"], Duration::from_secs(5)).await {
        Ok(output) => match output.exit_code {
            Some(0) => Some(true),
            Some(1) => Some(false),
            _ => None,
        },
        Err(_) => None,
    }
}

/// Ask the installed helper for its Apple Events permission to Mail.
///
/// The helper is the process that runs a scheduled send, so its consent state
/// is the one that decides whether a background send can start. `ask` triggers
/// the system prompt; only a user surface may pass true.
pub(super) async fn helper_automation_permission(
    ask: bool,
) -> Result<(PermissionState, String), String> {
    let payload = serde_json::json!({
        "op": "mail.permission",
        "ask": ask,
        // A user surface may bring the consent prompt to the front; a
        // background dispatcher must never steal focus.
        "activate": ask,
    });
    let response =
        leveler_os_helper::exchange(payload, Duration::from_secs(if ask { 140 } else { 20 }))
            .await
            .map_err(|error| format!("the OS helper could not answer: {error}"))?;
    let state = response
        .get("permission")
        .and_then(|value| value.as_str())
        .unwrap_or("unknown");
    let detail = response
        .get("detail")
        .and_then(|value| value.as_str())
        .unwrap_or(state)
        .to_string();
    let permission = match state {
        "granted" => PermissionState::Granted,
        "denied" => PermissionState::Denied,
        "not_determined" => PermissionState::NotDetermined,
        _ => PermissionState::Unknown,
    };
    Ok((permission, detail))
}

async fn helper_run_script(script: &str, payload_dir: Option<&str>, timeout: Duration) -> Result<leveler_execution::ProcessOutput, String> {
    let payload = serde_json::json!({
        "op": "mail.run",
        "script": script,
        "payload_dir": payload_dir,
        "timeout_secs": timeout.as_secs(),
    });
    let response = leveler_os_helper::exchange(payload, timeout + Duration::from_secs(30)).await?;
    if response.get("ok").and_then(|value| value.as_bool()) != Some(true) {
        return Err(response
            .get("detail")
            .and_then(|value| value.as_str())
            .unwrap_or("the OS helper did not run the mail script")
            .to_string());
    }
    let exit_code = response
        .get("exit_code")
        .and_then(|value| value.as_i64())
        .map(|code| code as i32);
    let timed_out = response
        .get("timed_out")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    Ok(leveler_execution::ProcessOutput {
        exit_code,
        timed_out,
        stdout: response
            .get("stdout")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string(),
        stderr: response
            .get("stderr")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string(),
        truncated: false,
        dropped_bytes: 0,
        live_dropped_bytes: 0,
    })
}

/// Sender accounts visible to a client preflight.
///
/// The probe runs only when Mail is already running and automation permission
/// is already granted. Discovery never launches Mail, and a missing
/// observation is reported as such rather than guessed.
pub(super) async fn mail_accounts(runner: &CommandRunner) -> crate::discover::MailAccountsReport {
    use crate::discover::MailAccountsReport;

    let unavailable = |state: &str, detail: String| MailAccountsReport {
        provider: "macos.mail",
        provider_name: "Apple Mail",
        state: state.to_string(),
        accounts: Vec::new(),
        detail,
    };
    if !Path::new(MAIL_APP).exists() {
        return unavailable("unsupported", "Apple Mail is not installed".into());
    }
    let (permission, permission_detail) = match helper_automation_permission(false).await {
        Ok(pair) => pair,
        Err(error) => (PermissionState::Unknown, error),
    };
    if permission == PermissionState::Unknown && permission_detail.contains("not running") {
        return unavailable("requires_application", permission_detail);
    }
    if permission != PermissionState::Granted {
        return unavailable("requires_permission", permission_detail);
    }
    let running = match run_probe(runner, PGREP, &["-x", "Mail"], Duration::from_secs(5)).await {
        Ok(output) => output.exit_code == Some(0),
        Err(error) => {
            return unavailable(
                "requires_application",
                format!("could not observe whether Mail is running: {error}"),
            )
        }
    };
    if !running {
        return unavailable(
            "requires_application",
            "Mail is not running; start it once so the sender accounts can be listed".into(),
        );
    }
    match helper_run_script(ACCOUNT_PROBE, None, Duration::from_secs(15)).await {
        Ok(output) if output.exit_code == Some(0) => {
            let accounts = parse_accounts(&output.stdout);
            if accounts.is_empty() {
                unavailable(
                    "requires_configuration",
                    "Mail has no enabled account with an email address".into(),
                )
            } else {
                let count = accounts.len();
                MailAccountsReport {
                    provider: "macos.mail",
                    provider_name: "Apple Mail",
                    state: "available".into(),
                    accounts,
                    detail: format!("{count} enabled account(s)"),
                }
            }
        }
        Ok(output) => unavailable(
            "unknown",
            format!(
                "the account probe exited with {:?}: {}",
                output.exit_code,
                first_line(&output.stderr)
            ),
        ),
        Err(error) => unavailable("unknown", error),
    }
}

/// Execute one planned mail script through the installed helper. The helper is
/// the Apple Events identity that holds the user's consent, so this works from
/// a launchd dispatcher after every client exited.
pub(super) async fn run_mail_plan(
    plan: &ActionPlan,
    timeout: Duration,
) -> Result<leveler_execution::ProcessOutput, String> {
    let args = plan.args();
    let script = args
        .get(1)
        .ok_or_else(|| "the mail plan carries no script".to_string())?;
    let payload_dir = args.get(2).map(String::as_str);
    helper_run_script(script, payload_dir, timeout).await
}

/// Parse the line-separated account probe output. Duplicate addresses (one
/// account may expose an alias twice) are collapsed case-insensitively.
pub(super) fn parse_accounts(stdout: &str) -> Vec<String> {
    let mut accounts: Vec<String> = Vec::new();
    for line in stdout.lines() {
        for part in line.split(',') {
            let address = part.trim();
            if address.is_empty() {
                continue;
            }
            if accounts
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(address))
            {
                continue;
            }
            accounts.push(address.to_string());
        }
    }
    accounts
}

fn system_tools() -> Vec<SystemToolReport> {    [
        (
            "osascript",
            OSASCRIPT,
            "runs the static AppleScript action plans",
        ),
        ("pgrep", PGREP, "observes whether Mail is already running"),
        (
            "open",
            "/usr/bin/open",
            "opens files and URLs without a shell",
        ),
        (
            "screencapture",
            "/usr/sbin/screencapture",
            "screen capture for Computer Use",
        ),
    ]
    .into_iter()
    .map(|(id, path, purpose)| SystemToolReport {
        id: id.to_string(),
        installed: Path::new(path).exists(),
        path: Some(path.to_string()),
        reason: if Path::new(path).exists() {
            Some(purpose.to_string())
        } else {
            Some(format!("{purpose}; not present at {path}"))
        },
    })
    .collect()
}

async fn run_probe(
    runner: &CommandRunner,
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<leveler_execution::ProcessOutput, String> {
    let mut request = ProcessRequest::new(
        program,
        args.iter().map(|arg| (*arg).to_string()).collect(),
        std::env::temp_dir(),
    );
    request.timeout = timeout;
    request.max_output_bytes = 64 * 1024;
    runner
        .run(request, CancellationToken::new())
        .await
        .map_err(|error| format!("{program} could not run: {error}"))
}

fn first_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("no diagnostic")
        .chars()
        .take(200)
        .collect()
}

pub(super) fn plan(action: ActionId, payload: Payload) -> Result<ActionPlan, NativeError> {
    let directory = tempfile::Builder::new()
        .prefix("leveler-native-")
        .tempdir()
        .map_err(|error| NativeError::Prepare {
            action: action.as_str(),
            detail: format!("could not create a private payload directory: {error}"),
        })?;
    let write = |name: &str, value: &str| {
        write_private(&directory.path().join(name), value.as_bytes()).map_err(|error| {
            NativeError::Prepare {
                action: action.as_str(),
                detail: format!("could not write {name}: {error}"),
            }
        })
    };
    match &payload {
        Payload::Message {
            from,
            to,
            subject,
            body,
        } => {
            write("from.txt", from)?;
            write("to.txt", to)?;
            write("subject.txt", subject)?;
            write("body.txt", body)?;
        }
        Payload::Check { to, subject } => {
            write("to.txt", to)?;
            write("subject.txt", subject)?;
        }
    }

    let (script, timeout) = match action {
        ActionId::MailDraftCreate => (DRAFT_SCRIPT, Duration::from_secs(90)),
        ActionId::MailSendOpenUi => (COMPOSE_SCRIPT, Duration::from_secs(90)),
        ActionId::MailSendSubmit => (SEND_SCRIPT, Duration::from_secs(120)),
        ActionId::MailSentCheck => (SENT_CHECK_SCRIPT, Duration::from_secs(240)),
    };
    let folder = directory.path().to_string_lossy().to_string();
    Ok(ActionPlan {
        action,
        provider: ProviderId::MacosMail,
        program: OSASCRIPT.to_string(),
        args: vec!["-e".to_string(), script.to_string(), folder],
        cwd: directory.path().to_path_buf(),
        timeout,
        _payload: directory,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message() -> Payload {
        Payload::Message {
            from: "sender@example.com".into(),
            to: "controlled@example.com".into(),
            subject: "报表 — \"quoted\"".into(),
            body: "line one\nline two $(rm -rf /) `whoami` — 中文\r\nend".into(),
        }
    }

    #[test]
    fn account_probe_output_is_line_separated_and_deduplicated() {
        let parsed = parse_accounts("me@example.com\n alias@example.com\r\nME@example.com\n\n");
        assert_eq!(parsed, vec!["me@example.com", "alias@example.com"]);
    }

    /// The exact user text lives in private files, never in the script or in
    /// argv, so AppleScript quoting cannot be escaped by message content.
    #[test]
    fn user_text_reaches_private_files_but_never_the_argv() {
        let payload = message();
        let Payload::Message {
            to,
            subject,
            body,
            ..
        } = payload.clone()
        else {
            unreachable!("message payload");
        };
        let plan = plan(ActionId::MailSendSubmit, payload).expect("a plan");

        assert_eq!(plan.program(), OSASCRIPT);
        assert_eq!(plan.action(), ActionId::MailSendSubmit);
        assert_eq!(plan.provider(), ProviderId::MacosMail);
        assert_eq!(plan.timeout(), Duration::from_secs(120));
        assert_eq!(plan.args().len(), 3);
        assert_eq!(plan.args()[0], "-e");
        assert_eq!(plan.args()[1], SEND_SCRIPT);
        for text in [&to, &subject, &body] {
            assert!(
                !plan.args().iter().any(|arg| arg.contains(text.as_str())),
                "user text leaked into argv: {text:?}"
            );
        }

        let read = |name: &str| std::fs::read_to_string(plan.cwd().join(name)).expect(name);
        assert_eq!(read("to.txt"), to);
        assert_eq!(read("subject.txt"), subject);
        assert_eq!(read("body.txt"), body);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(plan.cwd().join("body.txt"))
                .expect("body file")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn each_action_maps_to_its_own_static_script_and_timeout() {
        for (action, script, timeout) in [
            (
                ActionId::MailDraftCreate,
                DRAFT_SCRIPT,
                Duration::from_secs(90),
            ),
            (
                ActionId::MailSendOpenUi,
                COMPOSE_SCRIPT,
                Duration::from_secs(90),
            ),
            (
                ActionId::MailSendSubmit,
                SEND_SCRIPT,
                Duration::from_secs(120),
            ),
            (
                ActionId::MailSentCheck,
                SENT_CHECK_SCRIPT,
                Duration::from_secs(240),
            ),
        ] {
            let payload = match action {
                ActionId::MailSentCheck => Payload::Check {
                    to: "controlled@example.com".into(),
                    subject: "s".into(),
                },
                _ => message(),
            };
            let plan = plan(action, payload).expect("a plan");
            assert_eq!(plan.action(), action);
            assert_eq!(plan.args()[1], script, "{}", action.as_str());
            assert_eq!(plan.timeout(), timeout, "{}", action.as_str());
        }
    }

    #[test]
    fn a_check_plan_carries_no_body_file() {
        let plan = plan(
            ActionId::MailSentCheck,
            Payload::Check {
                to: "controlled@example.com".into(),
                subject: "s".into(),
            },
        )
        .expect("a plan");
        assert!(plan.cwd().join("to.txt").is_file());
        assert!(plan.cwd().join("subject.txt").is_file());
        assert!(!plan.cwd().join("body.txt").exists());
    }

}
