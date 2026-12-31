//! Turn captured credentials into a message the runtime can safely admit.
//!
//! This is the single admission transform for user text. It does three things
//! and nothing else:
//!
//! 1. Replaces each client placeholder with an opaque `[secret:sec_…]` token
//!    after taking custody of the value in the host vault.
//! 2. Refuses text that still carries a credential candidate — high-confidence
//!    or ambiguous — without the person's capture or explicit plaintext
//!    acknowledgement.
//! 3. Records the dotenv targets and explicit field assignments the person's
//!    own message names against every reference it mentions. That is the use
//!    authorization the broker enforces later; the model cannot widen it.
//!
//! Detection never rewrites text by itself: ordinary code is not touched, and
//! a plaintext acknowledgement returns the text exactly as typed. Refusal is
//! the only automatic outcome for an unacknowledged candidate, because the
//! alternative — silently sending it to a provider — is exactly the accident
//! this module exists to prevent.

use leveler_client_protocol::ClientError;
use leveler_client_protocol::SessionId;
use leveler_client_protocol::secret::SecretCapture;
use leveler_core::{SecretLevel, detect_secrets, masked_secret};
use leveler_execution::secret_vault::{SecretRef, SecretVault};

/// Most captures one message may carry. A message with more is a data dump,
/// not a request.
const MAX_CAPTURES_PER_MESSAGE: usize = 16;

/// Longest placeholder a client may choose.
const MAX_PLACEHOLDER_BYTES: usize = 256;

/// A prepared admission: the text the runtime may admit, and the captures
/// this call created.
///
/// The caller owns the refs. A turn that starts adopts them; a submission the
/// runtime definitively refuses revokes them synchronously, so the vault does
/// not wait for the TTL sweep. An unknown outcome (the handler was dropped,
/// the client vanished) proves nothing and must leave them to the TTL: a
/// revoke there could destroy a credential a running turn is using.
pub(crate) struct PreparedSecretInput {
    pub text: String,
    pub created: Vec<SecretRef>,
}

/// Prepare `content` for admission.
pub(crate) fn prepare_secret_input(
    vault: &SecretVault,
    session_id: &SessionId,
    content: &str,
    captures: &[SecretCapture],
    plaintext_ack: bool,
) -> Result<PreparedSecretInput, ClientError> {
    // The person made an explicit decision. It is recorded as their choice,
    // not as a detection result: do not rewrite what they asked to send.
    // A capture beside it is a different decision for the same bytes, so the
    // combination is malformed rather than one silently winning.
    //
    // A display mask is neither bytes nor a decision: it is how a transcript
    // renders a captured value. Admitting it would deliver a fake credential
    // to the model, so it is refused before either choice is considered.
    if leveler_core::contains_display_mask(content) {
        return Err(ClientError::CredentialNotAdmitted(
            "消息包含脱敏占位符（••••••），它是显示用的掩码而不是真实凭据；请重新输入，或用安全粘贴提供凭据"
                .to_string(),
        ));
    }
    if plaintext_ack {
        if !captures.is_empty() {
            return Err(ClientError::CredentialNotAdmitted(
                "不能同时选择安全接管和明文发送".to_string(),
            ));
        }
        authorize_referenced_uses(vault, session_id.as_str(), content);
        return Ok(PreparedSecretInput {
            text: content.to_string(),
            created: Vec::new(),
        });
    }
    if captures.len() > MAX_CAPTURES_PER_MESSAGE {
        return Err(ClientError::CredentialNotAdmitted(format!(
            "一条消息最多接管 {MAX_CAPTURES_PER_MESSAGE} 个凭据"
        )));
    }
    if captures.is_empty() {
        return match unadmitted_summary(content) {
            None => {
                authorize_referenced_uses(vault, session_id.as_str(), content);
                Ok(PreparedSecretInput {
                    text: content.to_string(),
                    created: Vec::new(),
                })
            }
            Some(summary) => Err(ClientError::CredentialNotAdmitted(format!(
                "消息中检测到疑似凭据（{summary}），但尚未安全接管。请确认后重试：                 在 TUI 中选择“安全接管”，或先用 /secret 粘贴凭据；                 如确需以明文发送，请在 TUI 中明确选择。"
            ))),
        };
    }

    // Validate every placeholder before taking custody of any value, so a
    // malformed request cannot leave the vault with unused captures.
    for (index, capture) in captures.iter().enumerate() {
        if capture.placeholder.is_empty()
            || capture.placeholder.len() > MAX_PLACEHOLDER_BYTES
            || capture.value.is_empty()
        {
            return Err(ClientError::CredentialNotAdmitted(
                "凭据接管的占位符或值为空".to_string(),
            ));
        }
        if captures[..index]
            .iter()
            .any(|earlier| earlier.placeholder == capture.placeholder)
        {
            return Err(ClientError::CredentialNotAdmitted(
                "凭据接管的占位符重复".to_string(),
            ));
        }
        let occurrences = content.matches(capture.placeholder.as_str()).count();
        if occurrences != 1 {
            return Err(ClientError::CredentialNotAdmitted(format!(
                "凭据占位符必须在消息中恰好出现一次（实际 {occurrences} 次）"
            )));
        }
    }

    let session = session_id.as_str();
    let mut created: Vec<SecretRef> = Vec::new();
    let mut by_value: Vec<(&str, SecretRef)> = Vec::new();
    let mut out = content.to_string();
    let mut registry_inputs: Vec<leveler_core::DetectedSecret> = Vec::new();
    for capture in captures {
        let value = capture.value.expose();
        if !by_value.iter().any(|(known, _)| *known == value) {
            registry_inputs.push(leveler_core::DetectedSecret {
                value: value.to_string(),
                key: capture
                    .key_hint
                    .clone()
                    .unwrap_or_else(|| "captured".to_string()),
            });
        }
        let reference =
            if let Some((_, reference)) = by_value.iter().find(|(known, _)| *known == value) {
                // The same value appearing twice is one credential: one capture,
                // one reference, so a later revoke covers every occurrence.
                reference.clone()
            } else {
                match vault.capture(session, value.to_string(), capture.key_hint.clone()) {
                    Ok(reference) => {
                        created.push(reference.clone());
                        by_value.push((value, reference.clone()));
                        reference
                    }
                    Err(error) => {
                        for created in &created {
                            vault.revoke(session, created);
                        }
                        return Err(ClientError::CredentialNotAdmitted(vault_message(error)));
                    }
                }
            };
        out = out.replace(
            capture.placeholder.as_str(),
            &format!("[secret:{}]", reference.as_str()),
        );
    }
    // The model receives references, but a Full-mode shell can read the
    // authorized `.env`. Registering the captured values means any later echo
    // of one is scrubbed from the durable and model-visible planes.
    leveler_core::register_session_secrets(session, &registry_inputs);

    // A capture is not a licence to send the rest: if the message still
    // carries an unadmitted credential candidate — high-confidence OR
    // ambiguous — nothing is admitted. Ambiguity is a decision the person
    // makes in the review; a client that never showed one has not made it.
    if let Some(summary) = unadmitted_summary(&out) {
        for created in &created {
            vault.revoke(session, created);
        }
        return Err(ClientError::CredentialNotAdmitted(format!(
            "消息中仍有未安全接管的疑似凭据（{summary}）；本次未发送任何内容"
        )));
    }
    // The admitted message is the user's own statement of what this capture
    // may be used for: the dotenv targets and explicit field assignments it
    // names. This runs only after every refusal check, so a rejected message
    // authorizes nothing.
    authorize_referenced_uses(vault, session, &out);
    Ok(PreparedSecretInput { text: out, created })
}

/// Apply the user's declared targets and fields to the references this
/// admitted message mentions.
///
/// The declaration is per reference, not per message: a target binds only to
/// the reference whose clause names it. A mention shared by several
/// references, or a positive mention in a multi-reference message that sits in
/// no reference's clause, is recorded as ambiguous and grants nothing. A
/// prohibition is recorded against every capture it can apply to and is
/// enforced even in Full. Unknown and foreign references are ignored: the
/// vault answers `false` and learns nothing.
fn authorize_referenced_uses(vault: &SecretVault, session: &str, content: &str) {
    let declarations: std::collections::BTreeMap<String, leveler_core::DotenvUseDeclaration> =
        leveler_core::dotenv_use_declarations(content)
            .into_iter()
            .collect();
    let mut seen: Vec<SecretRef> = Vec::new();
    let mut cursor = 0usize;
    while let Some(relative) = content[cursor..].find("[secret:") {
        let start = cursor + relative;
        let Some(close) = content[start..].find(']') else {
            break;
        };
        let end = start + close + 1;
        if let Some(reference_text) =
            leveler_core::parse_secret_reference_token(&content[start..end])
            && let Ok(reference) = SecretRef::parse(reference_text)
            && !seen.contains(&reference)
        {
            let declaration = declarations
                .get(reference_text)
                .cloned()
                .unwrap_or_default();
            vault.authorize_declaration(session, &reference, &declaration);
            seen.push(reference);
        }
        cursor = end;
    }
}

/// Take custody of every credential candidate in a clarification answer.
///
/// A clarification surface has no credential review: the person is answering
/// the agent's question, not composing a reviewed message. The safe decision
/// that needs no second UI is the one-way one — capture every detected value
/// and hand the model an opaque reference. The answer's own words stay in
/// place, so the model still receives the business information.
///
/// Returns the rewritten answer and the values that were captured, so the
/// caller can register them for the durable-plane scrub. Refuses (fail
/// closed) if custody cannot be completed; the question then stays live.
pub(crate) fn admit_clarification_answer(
    vault: &SecretVault,
    session: &SessionId,
    answer: &str,
) -> Result<ClarificationAdmission, ClientError> {
    let findings = detect_secrets(answer);
    if findings.is_empty() {
        return Ok(ClarificationAdmission {
            text: answer.to_string(),
            registered: Vec::new(),
            references: Vec::new(),
        });
    }
    let mut content = answer.to_string();
    let mut captures = Vec::new();
    for finding in findings.iter().rev() {
        let value = finding.value(answer).to_string();
        let placeholder = format!("{{{{secret-clarify:{}}}}}", leveler_core::new_uuid_string());
        content.replace_range(finding.start..finding.end, &placeholder);
        captures.push(SecretCapture::new(placeholder, value).with_key_hint(finding.key.clone()));
    }
    let prepared = prepare_secret_input(vault, session, &content, &captures, false)?;
    let registered = findings
        .iter()
        .map(|finding| leveler_core::DetectedSecret {
            value: finding.value(answer).to_string(),
            key: finding
                .key
                .clone()
                .unwrap_or_else(|| "clarification".to_string()),
        })
        .collect();
    // Only the references this attempt created. The answer may quote a
    // reference the person already owned; quoting is not authorship, and
    // revoking one on a retry would destroy a legitimate capability.
    let references = prepared.created;
    Ok(ClarificationAdmission {
        text: prepared.text,
        registered,
        references,
    })
}

/// A clarification answer after custody: its words, the values to register
/// for the durable-plane scrub, and the references this attempt created.
pub(crate) struct ClarificationAdmission {
    pub text: String,
    pub registered: Vec<leveler_core::DetectedSecret>,
    pub references: Vec<SecretRef>,
}

/// Refuse a task submitted through a channel that has no credential review.
///
/// A one-shot CLI invocation cannot show the TUI review, so it cannot record a
/// person's decision about a detected candidate. `allow_plaintext` is the
/// explicit opt-in for sending such text as visible plaintext; without it the
/// run does not start and nothing reaches a provider.
pub fn admit_uninteractive_input(content: &str, allow_plaintext: bool) -> Result<(), String> {
    if allow_plaintext {
        return Ok(());
    }
    match unadmitted_summary(content) {
        None => Ok(()),
        Some(summary) => Err(format!(
            "检测到疑似凭据（{summary}）。CLI 运行没有交互式凭据审查，本次未发送。\
             请使用 TUI 的安全接管或 /secret；只有在你明确要以明文发送时，\
             才加 --allow-plaintext-secrets。"
        )),
    }
}

/// Describe every credential candidate the message still carries, without
/// echoing a value. High-confidence and ambiguous are both named: the person
/// must decide either way, and the level is what the review is for.
fn unadmitted_summary(content: &str) -> Option<String> {
    let findings = detect_secrets(content);
    if findings.is_empty() {
        return None;
    }
    let mut labels: Vec<String> = findings
        .iter()
        .map(|finding| {
            let level = match finding.level {
                SecretLevel::HighConfidence => "高置信",
                SecretLevel::Ambiguous => "疑似",
            };
            let masked = masked_secret(finding.value(content));
            match finding.key.as_deref() {
                Some(key) => format!("{level} {key} {masked}"),
                None => format!("{level} {masked}"),
            }
        })
        .collect();
    labels.sort();
    labels.dedup();
    Some(labels.join(", "))
}

fn vault_message(error: leveler_execution::secret_vault::VaultError) -> String {
    use leveler_execution::secret_vault::VaultError;
    match error {
        VaultError::Invalid => "凭据为空或所属会话无效，未接管".to_string(),
        VaultError::TooLarge => "凭据超过 64 KiB，无法接管".to_string(),
        VaultError::TooMany => "本会话已捕获过多凭据，请先撤销不再需要的凭据".to_string(),
        VaultError::Unavailable | VaultError::Expired | VaultError::Revoked => {
            "凭据当前不可用，未接管".to_string()
        }
    }
}

#[cfg(test)]
mod tests {

    /// The text of a prepared admission. These tests are about what the
    /// runtime may admit; the capture list has its own assertions.
    fn prepare_text(
        vault: &SecretVault,
        session: &SessionId,
        content: &str,
        captures: &[SecretCapture],
        plaintext_ack: bool,
    ) -> Result<String, ClientError> {
        prepare_secret_input(vault, session, content, captures, plaintext_ack)
            .map(|prepared| prepared.text)
    }
    use super::*;
    use leveler_execution::secret_vault::SecretVault;

    const KEY: &str = "sk-2f8a1c9e4b7d6a5f3e2c1b0a";

    fn session() -> SessionId {
        SessionId::new("s")
    }

    fn references(prepared: &str) -> Vec<SecretRef> {
        prepared
            .split("[secret:")
            .skip(1)
            .filter_map(|rest| rest.split(']').next())
            .filter_map(|reference| SecretRef::parse(reference).ok())
            .collect()
    }

    #[test]
    fn a_bare_key_handoff_requires_a_decision() {
        let vault = SecretVault::new();
        let token = "mgzk1gr8k7bfm6z6t8ft6tdxd8ydmm5t";
        let content = format!("请用 key:{token} 继续跑测试");
        let error = prepare_text(&vault, &session(), &content, &[], false)
            .expect_err("an unadmitted key hand-off must be refused");
        let text = format!("{error}");
        assert!(text.contains("疑似凭据"), "{text}");
        let acknowledged = prepare_text(&vault, &session(), &content, &[], true)
            .expect("the explicit plaintext choice admits it unchanged");
        assert_eq!(acknowledged, content);
    }

    #[test]
    fn documentation_placeholders_are_not_refused() {
        let vault = SecretVault::new();
        let content =
            "Authorization: Bearer <YOUR_API_TOKEN>\n请将 <YOUR_API_TOKEN> 替换为实际 Token";
        let prepared = prepare_text(&vault, &session(), content, &[], false)
            .expect("a placeholder is a shape, not a credential");
        assert_eq!(prepared, content);
    }

    #[test]
    fn prose_mentions_leave_a_capture_unbound_for_consent() {
        let vault = SecretVault::new();
        let prepared = prepare_text(
            &vault,
            &session(),
            "把 DEMO_API_KEY={{capture:0}} 写入 .env，然后继续",
            &[SecretCapture::new("{{capture:0}}", KEY)],
            false,
        )
        .unwrap();
        let references = references(&prepared);
        assert_eq!(references.len(), 1);
        let scope = vault.use_scope("s", &references[0]).unwrap();
        // Natural-language polarity is not inferred by program code: a prose
        // mention never grants or denies an exact secret use by itself.
        assert!(scope.targets.is_empty(), "{scope:?}");
        assert!(scope.fields.is_empty(), "{scope:?}");
        assert!(scope.denied_targets.is_empty(), "{scope:?}");
        assert!(scope.denied_fields.is_empty(), "{scope:?}");
        assert!(!scope.ambiguous, "{scope:?}");
    }

    #[test]
    fn a_later_message_with_the_reference_does_not_grant_use_by_prose() {
        let vault = SecretVault::new();
        let reference = vault.capture("s", KEY.to_string(), None).expect("capture");
        let content = format!("请把它写到 .env.local\n[secret:{}]", reference.as_str());
        let prepared = prepare_text(&vault, &session(), &content, &[], false).unwrap();
        assert_eq!(prepared, content, "ordinary text is not rewritten");
        let scope = vault.use_scope("s", &reference).unwrap();
        assert!(scope.targets.is_empty(), "{scope:?}");
        assert!(scope.fields.is_empty(), "{scope:?}");
        // An explicit structured authorization is still recorded.
        assert!(vault.authorize_use("s", &reference, &[".env.local".into()], &[]));
        let scope = vault.use_scope("s", &reference).unwrap();
        assert_eq!(scope.targets, vec![".env.local".to_string()]);
    }

    #[test]
    fn a_reference_in_an_acknowledged_message_does_not_grant_use_by_prose() {
        let vault = SecretVault::new();
        let reference = vault.capture("s", KEY.to_string(), None).expect("capture");
        let content = format!("写到 .env.production：[secret:{}]", reference.as_str());
        let prepared = prepare_text(&vault, &session(), &content, &[], true).unwrap();
        assert_eq!(prepared, content);
        let scope = vault.use_scope("s", &reference).unwrap();
        assert!(scope.targets.is_empty(), "{scope:?}");
        assert!(scope.fields.is_empty(), "{scope:?}");
    }

    #[test]
    fn an_acknowledged_message_cannot_also_carry_captures() {
        let vault = SecretVault::new();
        let error = prepare_text(
            &vault,
            &session(),
            "{{a}}",
            &[SecretCapture::new("{{a}}", KEY)],
            true,
        )
        .expect_err("plaintext and capture are different decisions");
        assert!(!error.to_string().contains(KEY));
        assert_eq!(vault.len(), 0);
    }

    #[test]
    fn a_forged_reference_in_the_text_grants_nothing() {
        let vault = SecretVault::new();
        let forged = "sec_00000000000000000000000000000000";
        let content = format!("把 [secret:{forged}] 写到 .env");
        let prepared = prepare_text(&vault, &session(), &content, &[], false).unwrap();
        assert_eq!(prepared, content);
        let reference = SecretRef::parse(forged).unwrap();
        assert!(vault.use_scope("s", &reference).is_err());
    }

    #[test]
    fn a_channel_without_review_refuses_every_candidate_unless_told_otherwise() {
        for text in [
            format!("配置 DEEPSEEK_API_KEY={KEY}"),
            "配置密码 API_KEY=abc123def".to_string(),
        ] {
            let error = admit_uninteractive_input(&text, false)
                .expect_err("no review surface means no silent send");
            assert!(!error.contains(KEY), "{error}");
            assert!(!error.contains("abc123def"), "{error}");
            assert!(error.contains("--allow-plaintext-secrets"), "{error}");
            assert!(admit_uninteractive_input(&text, true).is_ok());
        }
        assert!(admit_uninteractive_input("帮我写一个排序函数", false).is_ok());
    }

    #[test]
    fn a_high_confidence_credential_is_refused_without_capture_or_ack() {
        let vault = SecretVault::new();
        let error = prepare_text(
            &vault,
            &session(),
            &format!("帮我配置 DEEPSEEK_API_KEY={KEY}"),
            &[],
            false,
        )
        .unwrap_err();
        let message = error.to_string();
        assert!(message.contains("凭据"), "{message}");
        assert!(
            !message.contains(KEY),
            "the refusal must not echo the value"
        );
        assert_eq!(vault.len(), 0);
    }

    #[test]
    fn plaintext_acknowledgement_sends_the_text_unchanged() {
        let vault = SecretVault::new();
        let text = format!("DEEPSEEK_API_KEY={KEY}");
        let prepared = prepare_text(&vault, &session(), &text, &[], true).unwrap();
        assert_eq!(prepared, text);
        assert_eq!(vault.len(), 0);
    }

    #[test]
    fn ambiguous_values_are_not_sent_without_a_persons_decision() {
        // A client that shows no review cannot prove the person saw the risk.
        // The safe outcome is a refusal with a way forward, not a silent send.
        let vault = SecretVault::new();
        let error = prepare_text(&vault, &session(), "API_KEY=abc123def", &[], false)
            .expect_err("an unreviewed ambiguous value must not be admitted");
        assert!(!error.to_string().contains("abc123def"));
        assert_eq!(vault.len(), 0);
    }

    #[test]
    fn ordinary_code_passes_through_unchanged() {
        let vault = SecretVault::new();
        for text in [
            "let password = config.password;",
            "API_KEY=${API_KEY}",
            "帮我写一个匹配 API_KEY=sk- 的正则",
        ] {
            assert_eq!(
                prepare_text(&vault, &session(), text, &[], false).unwrap(),
                text
            );
        }
    }

    #[test]
    fn a_capture_replaces_its_placeholder_and_stores_the_value() {
        let vault = SecretVault::new();
        let capture = SecretCapture::new("{{capture:0}}", KEY);
        let prepared = prepare_text(
            &vault,
            &session(),
            "帮我把 {{capture:0}} 配置到 .env",
            &[capture],
            false,
        )
        .unwrap();
        assert!(!prepared.contains(KEY), "{prepared}");
        assert!(prepared.starts_with("帮我把 [secret:sec_"), "{prepared}");
        assert!(prepared.ends_with(" 配置到 .env"), "{prepared}");
        assert_eq!(vault.available_count("s"), 1);
        let reference = prepared
            .split("[secret:")
            .nth(1)
            .and_then(|s| s.split(']').next())
            .unwrap();
        let reference = SecretRef::parse(reference).unwrap();
        assert_eq!(
            vault
                .with_value("s", &reference, |value| value.to_string())
                .unwrap(),
            KEY
        );
    }

    #[test]
    fn several_captures_are_replaced_independently() {
        let vault = SecretVault::new();
        let captures = vec![
            SecretCapture::new("{{a}}", KEY),
            SecretCapture::new("{{b}}", "ghp_16C7e42F292c6912E7710c838347Ae178B4a"),
        ];
        let prepared = prepare_text(
            &vault,
            &session(),
            "first {{a}} second {{b}}",
            &captures,
            false,
        )
        .unwrap();
        assert!(!prepared.contains("{{"), "{prepared}");
        assert!(!prepared.contains(KEY), "{prepared}");
        assert_eq!(prepared.matches("[secret:").count(), 2);
        assert_eq!(vault.available_count("s"), 2);
    }

    #[test]
    fn two_captures_stay_unbound_until_structured_authorization() {
        let vault = SecretVault::new();
        let other = "ghp_16C7e42F292c6912E7710c838347Ae178B4a";
        let prepared = prepare_text(
            &vault,
            &session(),
            "A_KEY={{a}} 写到 .env\nB_KEY={{b}} 写到 .env.production\n不要修改 .env.local",
            &[
                SecretCapture::new("{{a}}", KEY),
                SecretCapture::new("{{b}}", other),
            ],
            false,
        )
        .unwrap();
        let references = references(&prepared);
        assert_eq!(references.len(), 2);
        for reference in &references {
            let scope = vault.use_scope("s", reference).unwrap();
            assert!(scope.targets.is_empty(), "{scope:?}");
            assert!(scope.fields.is_empty(), "{scope:?}");
            assert!(scope.denied_targets.is_empty(), "{scope:?}");
            assert!(!scope.ambiguous, "{scope:?}");
        }
        let first = &references[0];
        let second = &references[1];
        assert!(vault.authorize_use("s", first, &[".env".into()], &["A_KEY".into()]));
        assert!(vault.authorize_use("s", second, &[".env.production".into()], &["B_KEY".into()]));
        let first_scope = vault.use_scope("s", first).unwrap();
        let second_scope = vault.use_scope("s", second).unwrap();
        assert_eq!(first_scope.targets, vec![".env".to_string()]);
        assert_eq!(first_scope.fields, vec!["A_KEY".to_string()]);
        assert_eq!(second_scope.targets, vec![".env.production".to_string()]);
        assert_eq!(second_scope.fields, vec!["B_KEY".to_string()]);
    }

    #[test]
    fn prose_targets_never_become_a_cartesian_grant() {
        let vault = SecretVault::new();
        let other = "ghp_16C7e42F292c6912E7710c838347Ae178B4a";
        let prepared = prepare_text(
            &vault,
            &session(),
            "这是两个测试 Key：\n\nSERVICE_A_KEY={{a}}\nSERVICE_B_KEY={{b}}\n\n\
             只把 A 配置到 .env。\n不要修改 .env.production。",
            &[
                SecretCapture::new("{{a}}", KEY),
                SecretCapture::new("{{b}}", other),
            ],
            false,
        )
        .unwrap();
        let references = references(&prepared);
        assert_eq!(references.len(), 2);
        for reference in &references {
            let scope = vault.use_scope("s", reference).unwrap();
            assert!(scope.targets.is_empty(), "{scope:?}");
            assert!(scope.fields.is_empty(), "{scope:?}");
            assert!(scope.denied_targets.is_empty(), "{scope:?}");
            assert!(!scope.ambiguous, "{scope:?}");
        }
    }

    #[test]
    fn a_missing_duplicate_or_empty_placeholder_is_refused_atomically() {
        let vault = SecretVault::new();
        for (content, placeholder) in [
            ("nothing here", "{{a}}"),
            ("{{a}} and {{a}}", "{{a}}"),
            ("{{a}}", ""),
        ] {
            let error = prepare_text(
                &vault,
                &session(),
                content,
                &[SecretCapture::new(placeholder, KEY)],
                false,
            )
            .unwrap_err();
            assert!(!error.to_string().contains(KEY));
            assert_eq!(vault.len(), 0, "a refused message stores nothing");
        }
    }

    #[test]
    fn an_uncaptured_high_confidence_value_rolls_back_the_captures() {
        let vault = SecretVault::new();
        let error = prepare_text(
            &vault,
            &session(),
            &format!("{{{{a}}}} and also API_KEY={KEY}"),
            &[SecretCapture::new("{{a}}", "hunter2-abc123")],
            false,
        )
        .unwrap_err();
        assert!(!error.to_string().contains(KEY));
        assert_eq!(
            vault.available_count("s"),
            0,
            "the first capture was revoked on refusal"
        );
    }

    #[test]
    fn too_many_captures_are_refused() {
        let vault = SecretVault::new();
        let captures: Vec<SecretCapture> = (0..=MAX_CAPTURES_PER_MESSAGE)
            .map(|i| SecretCapture::new(format!("{{{{c{i}}}}}"), "hunter2-abc123"))
            .collect();
        let content = (0..=MAX_CAPTURES_PER_MESSAGE)
            .map(|i| format!("{{{{c{i}}}}}"))
            .collect::<Vec<_>>()
            .join(" ");
        assert!(prepare_text(&vault, &session(), &content, &captures, false).is_err());
        assert_eq!(vault.len(), 0);
    }

    #[test]
    fn a_capture_of_a_second_identical_value_reuses_one_reference() {
        let vault = SecretVault::new();
        let captures = vec![
            SecretCapture::new("{{a}}", KEY),
            SecretCapture::new("{{b}}", KEY),
        ];
        let prepared = prepare_text(&vault, &session(), "{{a}} {{b}}", &captures, false).unwrap();
        let refs: Vec<&str> = prepared
            .split("[secret:")
            .skip(1)
            .filter_map(|s| s.split(']').next())
            .collect();
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0], refs[1], "one value, one reference");
        assert_eq!(vault.available_count("s"), 1);
    }

    /// The client review and the runtime rescan must see the same message.
    /// Capturing every finding the detector returned leaves nothing for the
    /// independent rescan to refuse — the exact failure that made a real
    /// first message unrecoverable.
    #[test]
    fn capturing_every_detected_finding_satisfies_the_runtime_rescan() {
        let vault = SecretVault::new();
        let text = "帐号密码：Alice2024 UpStream9x，请部署";
        let findings = detect_secrets(text);
        assert_eq!(findings.len(), 2, "{findings:?}");
        let mut content = text.to_string();
        let mut captures = Vec::new();
        for (index, finding) in findings.iter().enumerate().rev() {
            let value = finding.value(text).to_string();
            let placeholder = format!("{{{{capture:{index}}}}}");
            content.replace_range(finding.start..finding.end, &placeholder);
            captures.push(SecretCapture::new(placeholder, value));
        }
        let prepared = prepare_text(&vault, &session(), &content, &captures, false)
            .expect("the review's own findings are the complete capture set");
        assert_eq!(prepared.matches("[secret:").count(), 2, "{prepared}");
        assert!(!prepared.contains("Alice2024"), "{prepared}");
        assert!(!prepared.contains("UpStream9x"), "{prepared}");
        assert_eq!(vault.available_count("s"), 2);
    }

    /// A capture is not a licence to send the rest. A leftover candidate is
    /// refused atomically and the vault is left clean.
    #[test]
    fn a_leftover_ambiguous_value_rolls_back_the_captures() {
        let vault = SecretVault::new();
        let error = prepare_text(
            &vault,
            &session(),
            "{{a}} 密码：Alice2024 UpStream9x",
            &[SecretCapture::new("{{a}}", KEY)],
            false,
        )
        .expect_err("the second value was never captured");
        assert!(!error.to_string().contains("UpStream9x"));
        assert_eq!(vault.available_count("s"), 0);
    }

    /// A clarification has no review surface, so every detected value is
    /// captured and only references continue. The question stays answerable.
    #[test]
    fn a_clarification_answer_is_captured_before_it_settles() {
        let vault = SecretVault::new();
        let answer = "root 密码：hunter2-abc123，帐号密码：Alice2024 UpStream9x";
        let admission = admit_clarification_answer(&vault, &session(), answer).expect("capture");
        let prepared = admission.text;
        assert!(!prepared.contains("hunter2-abc123"), "{prepared}");
        assert!(!prepared.contains("Alice2024"), "{prepared}");
        assert!(!prepared.contains("UpStream9x"), "{prepared}");
        assert!(prepared.contains("root 密码："), "{prepared}");
        assert_eq!(prepared.matches("[secret:").count(), 3, "{prepared}");
        assert_eq!(vault.available_count("s"), 3);
        assert_eq!(admission.registered.len(), 3);
        assert_eq!(admission.references.len(), 3);
    }

    #[test]
    fn an_ordinary_clarification_answer_is_not_rewritten() {
        let vault = SecretVault::new();
        let admission =
            admit_clarification_answer(&vault, &session(), "用 8080 端口，域名 example.com")
                .expect("ordinary answer");
        assert_eq!(admission.text, "用 8080 端口，域名 example.com");
        assert!(admission.registered.is_empty());
        assert!(admission.references.is_empty());
        assert_eq!(vault.len(), 0);
    }

    /// A display mask is not a credential and must never be admitted as one.
    #[test]
    fn a_display_mask_is_refused_as_fake_input() {
        let vault = SecretVault::new();
        for text in [
            "密码是 •••••• (9 chars)",
            "使用明文：DEEPSEEK_API_KEY=sk-2f8a1c9e4b7d6a5f3e2c1b0a •••••• (40 chars)",
        ] {
            let error = prepare_text(&vault, &session(), text, &[], false)
                .expect_err("a mask is not the user's value");
            assert!(!error.to_string().contains("sk-2f8a"));
            assert_eq!(vault.len(), 0);
        }
    }

    /// A clarification answer may quote a reference the person already owns.
    /// Quoting is not authorship: the admission may report only the captures
    /// it created, or a later retry would revoke somebody else's capability.
    #[test]
    fn a_clarification_capture_never_claims_a_reference_the_answer_only_quotes() {
        let vault = SecretVault::new();
        let existing = vault
            .capture("s", "ExistingSyntheticValue9".to_string(), None)
            .expect("capture");
        let answer = format!(
            "用 [secret:{}] 并配置 DEEPSEEK_API_KEY={KEY}",
            existing.as_str()
        );
        let admission = admit_clarification_answer(&vault, &session(), &answer)
            .expect("the answer is admitted with a reference");
        assert!(admission.text.contains(existing.as_str()));
        assert_eq!(admission.references.len(), 1);
        assert_ne!(
            admission.references[0], existing,
            "only the capture this answer created may be revoked"
        );
        assert_eq!(vault.available_count("s"), 2, "both captures stay live");
    }
}
