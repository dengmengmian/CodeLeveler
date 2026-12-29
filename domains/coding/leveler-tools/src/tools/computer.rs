//! Native desktop observation and control.
//!
//! Observation and verification are read-only authorities.
//! `computer_observe` reads the screen and the accessibility tree,
//! `computer_verify` checks predicates and `computer_act` sends input. These are adapters over
//! [`leveler_cua::ComputerUse`], which owns the platform backend, the
//! observation generation and the element references. None of these tools carries a
//! loop, a plan, an approval decision or a screenshot log.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use leveler_cua::{
    ActOutcome, ActRequest, ActStatus, Availability, ComputerUse, ElementInfo, Modifier,
    MouseButton, Observation, Point, WindowInfo,
};
use leveler_execution::RiskLevel;

use crate::tool::{Tool, ToolContext, ToolError, ToolOutput};

const DEFAULT_DEPTH: u32 = 4;
const DEFAULT_MAX_NODES: u32 = 300;

// Keep a closed, flat object for provider compatibility. Each branch also
// closes its own field set, including explicitly supplied default values.
pub(super) fn branch(action: &str, required: &[&str], optional: &[&str]) -> Value {
    let mut properties = json!({"action": {"const": action}});
    for field in required.iter().chain(optional) {
        properties[*field] = json!({});
    }
    json!({"properties": properties, "required": required, "additionalProperties": false})
}

// As in Cua Driver's cua-driver-contract/inputs.rs, absence is optional,
// but null is not an alternative target (especially for a window capture).
fn desktop_schema<T: JsonSchema>() -> Value {
    let mut schema = super::schema_of::<T>();
    if let Some(fields) = schema["properties"].as_object_mut() {
        for field in fields.values_mut() {
            if let Some(types) = field["type"].as_array()
                && let Some(ty) = types.iter().find(|ty| **ty != "null")
            {
                field["type"] = ty.clone();
            }
            if let Some(object) = field.as_object_mut()
                && object.get("default").is_some_and(Value::is_null)
            {
                object.remove("default");
            }
        }
    }
    schema["properties"]["window"]["minimum"] = json!(1);
    schema
}

fn observe_schema(vision: bool) -> Value {
    let mut schema = desktop_schema::<ObserveInput>();
    let mut variants = vec![
        branch("availability", &[], &[]),
        branch("apps", &[], &[]),
        branch("windows", &[], &["app"]),
        branch("tree", &["window"], &["depth", "max_nodes"]),
    ];
    let fields = &mut schema["properties"];
    if vision {
        variants.push(branch("screenshot", &[], &["window"]));
    } else {
        fields["window"]["description"] = json!("Window id from windows, required for tree.");
    }
    let actions: Vec<_> = variants
        .iter()
        .map(|variant| &variant["properties"]["action"]["const"])
        .collect();
    fields["action"] = json!({"type":"string","enum":actions});
    fields["depth"]["default"] = json!(DEFAULT_DEPTH);
    fields["max_nodes"]["default"] = json!(DEFAULT_MAX_NODES);
    schema["oneOf"] = Value::Array(variants);
    schema
}

fn observe_guidance(input: &Value, vision: bool) -> &'static str {
    match input["action"].as_str() {
        Some("screenshot") if !vision => {
            "Screenshots require an enabled vision route. Use tree for accessible controls."
        }
        Some("screenshot") => {
            "screenshot takes only an optional positive window id. Omit window for the main display."
        }
        Some("tree") => {
            "tree requires a positive window id from windows, optional depth (1-8) and max_nodes (20-800)."
        }
        Some("windows") => "windows takes only an optional app name or pid string.",
        _ => {
            "Choose an advertised action and supply only its fields. availability and apps take no other fields."
        }
    }
}

// Direct callers can bypass registry validation. Recheck the same contract
// without echoing a rejected object, which can contain private input.
static OBSERVE_VALIDATOR: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
    jsonschema::validator_for(&observe_schema(true)).expect("valid desktop observation schema")
});

// ── computer_observe ────────────────────────────────────────────────────────

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ObserveAction {
    /// Report platform support, the interactive session and TCC grants.
    Availability,
    /// List applications that own a window.
    Apps,
    /// List windows, optionally filtered by application name or pid.
    Windows,
    /// Read one window's accessibility tree and mint element references.
    Tree,
    /// Capture a window or the main display as an image.
    Screenshot,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ObserveInput {
    /// What to observe.
    action: ObserveAction,
    /// `windows`: filter by application name (substring) or pid.
    #[serde(default)]
    app: Option<String>,
    /// `tree` / `screenshot`: window id from `windows`.
    #[serde(default)]
    window: Option<u64>,
    /// `tree`: how many levels below the window to read (1-8, default 4).
    #[serde(default)]
    #[schemars(range(min = 1, max = 8))]
    depth: Option<u32>,
    /// `tree`: maximum elements to return (20-800, default 300).
    #[serde(default)]
    #[schemars(range(min = 20, max = 800))]
    max_nodes: Option<u32>,
}

pub struct ComputerObserveTool {
    computer: Arc<ComputerUse>,
    vision: bool,
}

impl ComputerObserveTool {
    pub fn new(computer: Arc<ComputerUse>) -> Self {
        Self {
            computer,
            vision: true,
        }
    }

    pub fn with_vision(mut self, vision: bool) -> Self {
        self.vision = vision;
        self
    }
}

#[async_trait]
impl Tool for ComputerObserveTool {
    fn name(&self) -> &'static str {
        "computer_observe"
    }

    fn description(&self) -> &'static str {
        if !self.vision {
            return "List applications and windows or read a window's accessibility tree. \
                    Use its element references for computer_act.";
        }
        "Observe the desktop: list applications and windows, read a window's \
         accessibility tree (returns element references for computer_act), or \
         capture the main display or a previously observed window. Convert \
         screenshot pixels to screen points using x = origin.x + pixel_x / scale_x \
         and y = origin.y + pixel_y / scale_y."
    }

    fn requires_workspace(&self) -> bool {
        false
    }

    fn input_schema(&self) -> serde_json::Value {
        observe_schema(self.vision)
    }

    fn invalid_input_guidance(&self, input: &Value) -> Option<String> {
        Some(observe_guidance(input, self.vision).into())
    }

    fn risk(&self) -> RiskLevel {
        RiskLevel::Safe
    }

    fn exact_call_consent(&self) -> bool {
        true
    }

    fn approval_reason(&self, input: &Value, _: &ToolContext) -> Option<String> {
        let window = input.get("window").and_then(Value::as_u64);
        let data = match input.get("action")?.as_str()? {
            "apps" => "应用名称、进程和前台状态".to_string(),
            "windows" => "匹配窗口的标题和位置".to_string(),
            "tree" => format!("窗口 {} 的标题、控件及其内容", window?),
            "screenshot" if self.vision => match window {
                Some(id) => format!("窗口 {id} 的截图和标题"),
                None => "整个主显示器的截图".to_string(),
            },
            _ => return None,
        };
        Some(format!("将{data}发送给当前模型并保存到本次会话"))
    }

    fn replay_is_side_effect_free(&self) -> bool {
        true
    }

    async fn execute(
        &self,
        input: serde_json::Value,
        context: ToolContext,
        cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        if (!self.vision && input.get("action").is_some_and(|v| v == "screenshot"))
            || !OBSERVE_VALIDATOR.is_valid(&input)
        {
            return Ok(ToolOutput::error(observe_guidance(&input, self.vision)));
        }
        if cancellation.is_cancelled() {
            return Ok(ToolOutput::error(
                leveler_cua::CuaError::Cancelled.to_string(),
            ));
        }
        let input: ObserveInput = super::parse_input(self.name(), input)?;
        let scope = context.session_scope().to_string();
        let computer = self.computer.clone();
        match input.action {
            ObserveAction::Availability => {
                match blocking_raw(move || {
                    let availability = computer.availability()?;
                    // displays() preflights screen capture access without prompting.
                    let displays = if availability.interactive_session {
                        computer.recording_displays()
                    } else {
                        Err("no interactive desktop session".into())
                    };
                    Ok((availability, displays))
                })
                .await
                {
                    Ok((availability, displays)) => {
                        Ok(availability_output(&availability, displays))
                    }
                    Err(error) => Ok(ToolOutput::error(error.to_string())),
                }
            }
            ObserveAction::Apps => match blocking_raw(move || computer.apps()).await {
                Ok(apps) => {
                    let mut text = format!("{} applications with windows\n", apps.len());
                    for app in &apps {
                        let _ = writeln!(
                            text,
                            "pid={} {:?} windows={}{}",
                            app.pid,
                            app.name,
                            app.window_count,
                            if app.frontmost { " frontmost" } else { "" }
                        );
                    }
                    Ok(ToolOutput::ok(text))
                }
                Err(error) => Ok(ToolOutput::error(error.to_string())),
            },
            ObserveAction::Windows => {
                let app = input.app.clone();
                match blocking_raw(move || computer.windows(&scope, app.as_deref())).await {
                    Ok(windows) => Ok(ToolOutput::ok(describe_windows(
                        &windows,
                        input.app.as_deref(),
                    ))),
                    Err(error) => Ok(ToolOutput::error(error.to_string())),
                }
            }
            ObserveAction::Tree => {
                let Some(window) = input.window else {
                    return Ok(ToolOutput::error(
                        "computer_observe tree needs `window` from an observation",
                    ));
                };
                let depth = input.depth.unwrap_or(DEFAULT_DEPTH);
                let max_nodes = input.max_nodes.unwrap_or(DEFAULT_MAX_NODES);
                let bridge = CancelBridge::new(cancellation);
                let cancel = bridge.cancel.clone();
                let observation = blocking_raw(move || {
                    computer.observe_window(&scope, window, depth, max_nodes, Some(cancel))
                })
                .await;
                drop(bridge);
                match observation {
                    Ok(observation) => Ok(ToolOutput::ok(describe_tree(&observation))),
                    Err(error) => Ok(ToolOutput::error(error.to_string())),
                }
            }
            ObserveAction::Screenshot => {
                let window = input.window;
                let bridge = CancelBridge::new(cancellation.clone());
                let cancel = bridge.cancel.clone();
                let output = blocking_raw(move || {
                    let screenshot =
                        computer.screenshot_cancellable(&scope, window, cancel.clone())?;
                    if cancel.load(Ordering::Acquire) {
                        return Err(leveler_cua::CuaError::Cancelled);
                    }
                    let image = leveler_media::process_image(&screenshot.png).map_err(|error| {
                        leveler_cua::CuaError::Backend {
                            backend: "image",
                            detail: error.to_string(),
                        }
                    })?;
                    if cancel.load(Ordering::Acquire) {
                        return Err(leveler_cua::CuaError::Cancelled);
                    }
                    if let Some(id) = &screenshot.capture_id {
                        computer.resize_capture(&scope, id, image.width, image.height)?;
                    }
                    Ok(screenshot_output(&screenshot, &image))
                })
                .await
                .unwrap_or_else(|error| ToolOutput::error(error.to_string()));
                if cancellation.is_cancelled() {
                    return Ok(ToolOutput::error(
                        leveler_cua::CuaError::Cancelled.to_string(),
                    ));
                }
                Ok(output)
            }
        }
    }
}

fn screenshot_output(
    screenshot: &leveler_cua::Screenshot,
    processed: &leveler_media::ProcessedImage,
) -> ToolOutput {
    let bounds = screenshot.bounds;
    let scale_x = f64::from(processed.width) / bounds.width;
    let scale_y = f64::from(processed.height) / bounds.height;
    if !bounds.x.is_finite()
        || !bounds.y.is_finite()
        || !scale_x.is_finite()
        || !scale_y.is_finite()
        || scale_x <= 0.0
        || scale_y <= 0.0
    {
        return ToolOutput::error("Cannot map the screenshot to valid screen coordinates.");
    }
    let mut text = format!(
        "captured {}\nimage: {}x{} px ({} KB)",
        screenshot.target,
        processed.width,
        processed.height,
        processed.png.len() / 1024
    );
    if processed.width != screenshot.width || processed.height != screenshot.height {
        let _ = write!(
            text,
            "\ndownscaled from {}x{} px",
            screenshot.width, screenshot.height
        );
    }
    if let Some(window) = &screenshot.window {
        let _ = write!(
            text,
            "\nwindow: id={} app={:?} title={:?} bounds={}",
            window.id,
            window.app,
            window.title,
            describe_bounds(window)
        );
    }
    let _ = write!(
        text,
        "\nscale: {scale_x:.4} horizontal image pixels per screen point\norigin: x={} y={}\nscale_x: {scale_x} scale_y: {scale_y}\nscreen points: x = origin.x + pixel_x / scale_x, y = origin.y + pixel_y / scale_y",
        bounds.x, bounds.y
    );
    if let Some(id) = &screenshot.capture_id {
        let _ = write!(
            text,
            "\ncapture_id: {id} (single use, up to 60s). For click or drag pass window, capture_id and image pixels without conversion."
        );
    }
    let data = base64_encode(&processed.png);
    ToolOutput::ok(text).with_metadata(serde_json::json!({
        "screenshot": {
            "capture_id": screenshot.capture_id,
            "window": screenshot.window.as_ref().map(|window| window.id),
            "origin": {"x":bounds.x,"y":bounds.y},
            "scale_x": scale_x, "scale_y": scale_y,
            "width": processed.width, "height": processed.height,
        },
        "image": {
            "media_type": leveler_media::PROCESSED_MIME,
            "data": data,
        }
    }))
}

// ── computer_act ────────────────────────────────────────────────────────────

/// Structured status shared with hosts that settle desktop effects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComputerActionStatus {
    Applied,
    CalledOnly,
    Unchanged,
    Unknown,
    Partial,
    Cancelled,
    Rejected,
    Error,
}

impl From<ActStatus> for ComputerActionStatus {
    fn from(status: ActStatus) -> Self {
        match status {
            ActStatus::Applied => Self::Applied,
            ActStatus::CalledOnly => Self::CalledOnly,
            ActStatus::Unchanged => Self::Unchanged,
            ActStatus::Unknown => Self::Unknown,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ActAction {
    /// Open an installed application by its system identifier.
    OpenApp,
    /// Move and resize an observed window.
    SetWindowFrame,
    /// Invoke an exact menu item in an observed application.
    InvokeMenu,
    /// Bring an application to the front.
    ActivateApp,
    /// Raise one window and give it keyboard focus.
    FocusWindow,
    /// Click an element reference, or a screen point in an observed window.
    Click,
    /// Type into an element reference, or into the focused window.
    Type,
    /// Press one key with optional modifiers in the focused window.
    Key,
    /// Scroll the focused window at a point (default: window center).
    Scroll,
    /// Drag from (x, y) to (end_x, end_y) in the same observed window.
    Drag,
    /// Set an accessibility value directly.
    SetValue,
    /// Run one of the element's advertised accessibility actions.
    PerformAction,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Button {
    #[default]
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ModifierInput {
    Command,
    Control,
    Alt,
    Shift,
}

impl From<ModifierInput> for Modifier {
    fn from(value: ModifierInput) -> Self {
        match value {
            ModifierInput::Command => Self::Command,
            ModifierInput::Control => Self::Control,
            ModifierInput::Alt => Self::Alt,
            ModifierInput::Shift => Self::Shift,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ActInput {
    /// What to do.
    action: ActAction,
    /// `open_app`: macOS bundle id or Windows packaged AUMID. No paths or commands.
    #[serde(default)]
    #[schemars(length(min = 1, max = 255))]
    app_id: Option<String>,
    /// Exact menu titles starting at the menu bar, e.g. ["File", "Open…"].
    #[serde(default)]
    path: Option<Vec<String>>,
    /// Window screenshot id. Click or drag in delivered image pixels with this id.
    #[serde(default)]
    capture_id: Option<String>,
    /// New window width in logical points.
    #[serde(default)]
    #[schemars(range(min = 1, max = 65535))]
    width: Option<u16>,
    /// New window height in logical points.
    #[serde(default)]
    #[schemars(range(min = 1, max = 65535))]
    height: Option<u16>,
    /// `activate_app`: application pid from `computer_observe windows`.
    #[serde(default)]
    #[schemars(range(min = 1, max = 4294967295u32))]
    pid: Option<u32>,
    /// The window this action belongs to. Required for raw input (`key`,
    /// `scroll`, point `click`); optional when a reference names it.
    #[serde(default)]
    window: Option<u64>,
    /// Element reference from `computer_observe tree`.
    #[serde(default)]
    reference: Option<String>,
    /// X in screen points (image pixels with capture_id). Use with y.
    #[serde(default)]
    x: Option<f64>,
    /// Y in screen points (image pixels with capture_id).
    #[serde(default)]
    y: Option<f64>,
    /// Drag endpoint X in the same units as x.
    #[serde(default)]
    end_x: Option<f64>,
    /// Drag endpoint Y in the same units as y.
    #[serde(default)]
    end_y: Option<f64>,
    /// `click`: mouse button.
    #[serde(default)]
    button: Button,
    /// `click`: click count (1-3).
    #[serde(default = "one")]
    #[schemars(range(min = 1, max = 3))]
    count: u8,
    /// `type`: text to enter.
    #[serde(default)]
    #[schemars(length(min = 1))]
    text: Option<String>,
    /// `type`: press Return after the text.
    #[serde(default)]
    submit: bool,
    /// `key`: key name (letters, digits, punctuation, return, tab, escape,
    /// arrows, home, end, pageup, pagedown, f1..f12).
    #[serde(default)]
    key: Option<String>,
    /// `key`: modifiers held while the key is pressed.
    #[serde(default)]
    modifiers: Vec<ModifierInput>,
    /// `scroll`: horizontal lines (positive scrolls right).
    #[serde(default)]
    dx: Option<f64>,
    /// `scroll`: vertical lines (positive scrolls down).
    #[serde(default)]
    dy: Option<f64>,
    /// `set_value`: required string. Use "" to clear the value.
    #[serde(default)]
    value: Option<String>,
    /// `perform_action`: an action name the element advertises.
    #[serde(default)]
    accessibility_action: Option<String>,
    /// Permit raising the window when another application is frontmost.
    /// Without it, raw input refuses a focus conflict instead of stealing
    /// focus. Semantic actions (AXPress, AXValue) do not need it.
    #[serde(default)]
    activate: bool,
}

fn one() -> u8 {
    1
}

fn verification_schema(standalone: bool) -> Value {
    let selector = json!({"type":"string","minLength":1,"maxLength":512,"pattern":r"\S"});
    let element = json!({
        "type":"object","additionalProperties":false,"required":["selector"],"minProperties":2,
        "properties":{
            "selector":{"type":"object","additionalProperties":false,"minProperties":1,
                "properties":{"role":selector,"label_contains":selector}},
            "exists":{"const":true},"enabled":{"type":"boolean"},"selected":{"type":"boolean"},
            "value_equals":{"type":"string","maxLength":4096}
        }
    });
    let window = json!({"type":"object","additionalProperties":false,"minProperties":1,
        "properties":{"exists":{"type":"boolean"},"bounds":{"type":"object","additionalProperties":false,
            "required":["x","y","width","height"],"properties":{
                "x":{"type":"number"},"y":{"type":"number"},"width":{"type":"number","exclusiveMinimum":0},
                "height":{"type":"number","exclusiveMinimum":0},"tolerance_px":{"type":"number","minimum":0,"maximum":100}
            }}},
        "not":{"additionalProperties":false,"required":["bounds","exists"],"properties":{"bounds":{},"exists":{"const":false}}}
    });
    let mut schema = json!({"type":"object","additionalProperties":false,"required":["expect"],
        "properties":{
            "expect":{"type":"array","minItems":1,"maxItems":8,"items":{
                "type":"object","minProperties":1,"maxProperties":1,"additionalProperties":false,
                "properties":{"element":element,"window":window}}},
            "timeout_ms":{"type":"integer","minimum":0,"maximum":10000,"default":5000},
            "stable_samples":{"type":"integer","minimum":1,"maximum":5}
        },
        "not":{"additionalProperties":false,"required":["timeout_ms","stable_samples"],"properties":{"expect":{},"timeout_ms":{"const":0},"stable_samples":{"minimum":2}}}
    });
    if standalone {
        schema["not"]["properties"]["window"] = json!({});
        schema["required"] = json!(["window", "expect"]);
        schema["properties"]["window"] = json!({"type":"integer","minimum":1,"maximum":u64::MAX});
    }
    schema
}

static VERIFY_VALIDATOR: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
    jsonschema::validator_for(&verification_schema(true)).expect("valid window verification schema")
});

pub struct ComputerVerifyTool(pub Arc<ComputerUse>);

#[async_trait]
impl Tool for ComputerVerifyTool {
    fn name(&self) -> &'static str {
        "computer_verify"
    }
    fn description(&self) -> &'static str {
        "Check 1-8 expectations on a window observed in this session. All must hold together. Returns satisfied, unsatisfied or unknown. Only satisfied confirms the requested state. Use timeout_ms=0 for a single sample."
    }
    fn risk(&self) -> RiskLevel {
        RiskLevel::Safe
    }
    fn requires_workspace(&self) -> bool {
        false
    }
    fn exact_call_consent(&self) -> bool {
        true
    }
    fn replay_is_side_effect_free(&self) -> bool {
        true
    }
    fn approval_reason(&self, input: &Value, _: &ToolContext) -> Option<String> {
        Some(format!("验证窗口 {} 的界面状态", input["window"].as_u64()?))
    }
    fn input_schema(&self) -> Value {
        verification_schema(true)
    }
    async fn execute(
        &self,
        input: Value,
        context: ToolContext,
        cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        if !VERIFY_VALIDATOR.is_valid(&input) {
            return Ok(ToolOutput::error(
                "Provide an observed window and 1-8 valid window or element expectations.",
            ));
        }
        let scope = context.session_scope().to_owned();
        let computer = self.0.clone();
        let bridge = CancelBridge::new(cancellation);
        let cancel = bridge.cancel.clone();
        let result = blocking_raw(move || {
            let target = computer.verification_target(&scope, input["window"].as_u64(), None)?;
            computer.verify(&scope, target, input, cancel)
        })
        .await;
        Ok(match result {
            Ok(report) => ToolOutput::ok(report.to_string())
                .with_metadata(json!({"computer_verification":report})),
            Err(e) => ToolOutput::error(e.to_string())
                .with_metadata(json!({"computer_verification":{"status":"unknown"}})),
        })
    }
}

fn act_schema() -> Value {
    let mut schema = desktop_schema::<ActInput>();
    let fields = &mut schema["properties"];
    fields["app_id"]["pattern"] = if cfg!(windows) {
        json!(r"^[a-zA-Z0-9][a-zA-Z0-9.-]*_[a-zA-Z0-9]+![a-zA-Z0-9][a-zA-Z0-9.-]*$")
    } else {
        json!(r"^[a-zA-Z0-9][a-zA-Z0-9-]*(\.[a-zA-Z0-9][a-zA-Z0-9-]*)+$")
    };
    fields["path"]["minItems"] = json!(1);
    fields["path"]["maxItems"] = json!(16);
    fields["path"]["items"] = json!({
        "type":"string","minLength":1,"maxLength":256,
        "pattern":r"^[^\s\x00-\x1f\x7f-\x9f](?:[^\x00-\x1f\x7f-\x9f]*[^\s\x00-\x1f\x7f-\x9f])?$"
    });
    fields["capture_id"]["pattern"] = json!("^capture_[a-f0-9]{32}_[a-f0-9]{16}$");
    fields["verify"] = verification_schema(false);
    let window_branch = |action: &str, required: &[&str], optional: &[&str]| {
        let mut variant = branch(action, required, optional);
        variant["properties"]["verify"] = json!({});
        variant
    };
    let mut frame = window_branch(
        "set_window_frame",
        &["window", "x", "y", "width", "height"],
        &[],
    );
    for axis in ["x", "y"] {
        frame["properties"][axis] = json!({"type":"integer","minimum":-100000,"maximum":100000});
    }
    for field in ["reference", "key", "accessibility_action"] {
        fields[field]["pattern"] = json!(r"\S");
    }
    // Backends scroll in whole lines. Require at least one direction
    // whose magnitude will not round down to zero.
    let mut scroll = window_branch("scroll", &["window"], &["dx", "dy", "x", "y", "activate"]);
    scroll["dependentRequired"] = json!({"x":["y"],"y":["x"]});
    let mut still = window_branch("scroll", &[], &["window", "activate", "x", "y", "dx", "dy"]);
    for field in ["dx", "dy"] {
        still["properties"][field] = json!({"exclusiveMinimum":-0.5,"exclusiveMaximum":0.5});
        #[cfg(windows)]
        {
            fields[field]["minimum"] = json!(-1000);
            fields[field]["maximum"] = json!(1000);
        }
        #[cfg(not(windows))]
        {
            fields[field]["minimum"] = json!(i32::MIN);
            fields[field]["maximum"] = json!(i32::MAX);
        }
    }
    let mut pixel_click = window_branch(
        "click",
        &["window", "capture_id", "x", "y"],
        &["button", "count", "activate"],
    );
    let mut pixel_drag = window_branch(
        "drag",
        &["window", "capture_id", "x", "y", "end_x", "end_y"],
        &["activate"],
    );
    for axis in ["x", "y"] {
        pixel_click["properties"][axis] = json!({"minimum":0});
    }
    for axis in ["x", "y", "end_x", "end_y"] {
        pixel_drag["properties"][axis] = json!({"minimum":0});
    }
    scroll["not"] = still;
    let mut typing = window_branch(
        "type",
        &["text"],
        &["window", "reference", "activate", "submit"],
    );
    typing["anyOf"] = json!([{"required":["window"]},{"required":["reference"]}]);
    schema["oneOf"] = json!([
        branch("open_app", &["app_id"], &[]),
        frame,
        window_branch("invoke_menu", &["window", "path"], &["activate"]),
        branch("activate_app", &["pid"], &["activate"]),
        window_branch("focus_window", &["window"], &["activate"]),
        window_branch(
            "click",
            &["reference"],
            &["window", "button", "count", "activate"]
        ),
        window_branch(
            "click",
            &["window", "x", "y"],
            &["button", "count", "activate"]
        ),
        window_branch(
            "drag",
            &["window", "x", "y", "end_x", "end_y"],
            &["activate"]
        ),
        pixel_click,
        pixel_drag,
        typing,
        window_branch("key", &["window", "key"], &["modifiers", "activate"]),
        scroll,
        window_branch("set_value", &["reference", "value"], &["window"]),
        window_branch(
            "perform_action",
            &["reference", "accessibility_action"],
            &["window"]
        ),
    ]);
    schema
}

static ACT_VALIDATOR: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
    jsonschema::validator_for(&act_schema()).expect("valid desktop action schema")
});

fn act_guidance(input: &Value) -> &'static str {
    match input["action"].as_str() {
        Some("open_app") => {
            "open_app requires only app_id (macOS bundle id or Windows packaged AUMID)."
        }
        Some("set_window_frame") => {
            "set_window_frame requires window, integer x/y (-100000 to 100000) and width/height (1 to 65535)."
        }
        Some("invoke_menu") => {
            "invoke_menu requires window and path (1–16 exact non-empty menu titles)."
        }
        Some("click" | "drag") if input.get("capture_id").is_some() => {
            "Use capture_id from a fresh window screenshot with the same window and non-negative image pixels. Drag also requires end_x and end_y."
        }
        Some("drag") => {
            "drag requires one observed window, x, y, end_x and end_y in logical screen points."
        }
        Some("set_value") => {
            "set_value requires reference and a string value (empty to clear). Only window is optional."
        }
        Some("perform_action") => {
            "perform_action requires reference and the advertised accessibility_action. Only window is optional."
        }
        Some("click") => {
            "click requires reference or window with both x and y. count is 1-3, button is left or right."
        }
        Some("type") => {
            "type requires non-empty text and reference or window. submit and activate are optional booleans."
        }
        Some("key") => {
            "key requires window and a non-empty key. Only modifiers and activate are optional."
        }
        Some("scroll") => {
            "scroll requires window and dx or dy of at least half a line in magnitude. Provide both x and y or neither."
        }
        Some("focus_window") => "focus_window requires a positive window id.",
        Some("activate_app") => "activate_app requires a positive application pid.",
        _ => "Choose an advertised computer_act action and supply only its fields.",
    }
}

pub struct ComputerActTool {
    computer: Arc<ComputerUse>,
}

impl ComputerActTool {
    pub fn new(computer: Arc<ComputerUse>) -> Self {
        Self { computer }
    }
}

#[async_trait]
impl Tool for ComputerActTool {
    fn name(&self) -> &'static str {
        "computer_act"
    }

    fn description(&self) -> &'static str {
        "Open or activate an application, move or resize a window, invoke a menu, focus a window, \
         click or type at an element reference, press keys, scroll, drag, or set an \
         accessibility value. Prefer a reference over coordinates. For clicks or drags, \
         use capture_id with image pixels or omit it for logical screen points. Raw input \
         targets the focused window; pass activate=true to bring the target \
         forward when another application is frontmost. The result reports \
         what the platform accepted and what a fresh observation verified. \
         Optionally set verify.expect for a window action to check its original target after delivery. \
         An unmet or unknown expectation does not undo the action. Do not repeat it blindly."
    }

    fn requires_workspace(&self) -> bool {
        false
    }

    fn input_schema(&self) -> serde_json::Value {
        act_schema()
    }

    fn invalid_input_guidance(&self, input: &Value) -> Option<String> {
        Some(act_guidance(input).into())
    }

    fn risk(&self) -> RiskLevel {
        RiskLevel::Destructive
    }

    fn exact_call_consent(&self) -> bool {
        true
    }

    fn approval_reason(&self, input: &serde_json::Value, context: &ToolContext) -> Option<String> {
        let action = input
            .get("action")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("desktop action");
        let window = input.get("window").and_then(serde_json::Value::as_u64);
        let reference = input.get("reference").and_then(serde_json::Value::as_str);
        let pid = input.get("pid").and_then(serde_json::Value::as_u64);
        let target = self
            .computer
            .target_label(context.session_scope(), window, reference)
            .or_else(|| window.map(|window| format!("window {window}")))
            .or_else(|| reference.map(str::to_string))
            .or_else(|| pid.map(|pid| format!("pid {pid}")))
            .or_else(|| {
                input
                    .get("app_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "the desktop".into());
        Some(format!("computer: {action} on {target}"))
    }

    async fn execute(
        &self,
        input: serde_json::Value,
        context: ToolContext,
        cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        if !ACT_VALIDATOR.is_valid(&input) {
            return Ok(rejected_action(Value::Null, act_guidance(&input)));
        }
        let action = input["action"].clone();
        let guidance = act_guidance(&input);
        let mut input = input;
        let verify = input.as_object_mut().and_then(|args| args.remove("verify"));
        let Ok(input) = super::parse_input::<ActInput>(self.name(), input) else {
            return Ok(rejected_action(action, guidance));
        };
        let scope = context.session_scope().to_string();
        let request = match build_request(&input) {
            Ok(request) => request,
            Err(message) => return Ok(rejected_action(action, message)),
        };
        let activate = input.activate;
        let computer = self.computer.clone();
        let bridge = CancelBridge::new(cancellation);
        let cancel = bridge.cancel.clone();
        let outcome = blocking_raw(move || {
            let target = verify
                .as_ref()
                .map(|_| {
                    computer.verification_target(&scope, input.window, input.reference.as_deref())
                })
                .transpose()?;
            let effect = match input.capture_id {
                Some(id) => computer.act_on_capture(&scope, &id, request, activate, cancel.clone()),
                None => computer.act_cancellable(&scope, request, activate, cancel.clone()),
            }?;
            let report = target.zip(verify).map(|(target, check)| {
                computer
                    .verify(&scope, target, check, cancel)
                    .unwrap_or_else(|e| json!({"status":"unknown","reason":e.to_string()}))
            });
            Ok((effect, report))
        })
        .await;
        drop(bridge);
        Ok(match outcome {
            Err(e) => action_output(action, Err(e)),
            Ok((effect, report)) => {
                let mut output = action_output(action, Ok(effect));
                if let Some(report) = report {
                    let _ = write!(output.content, "\npostcondition: {report}");
                    output.metadata["computer_verification"] = report;
                }
                output
            }
        })
    }
}

fn build_request(input: &ActInput) -> Result<ActRequest, String> {
    let point = match (input.x, input.y) {
        (Some(x), Some(y)) => Some(Point { x, y }),
        (None, None) => None,
        _ => return Err("click needs both `x` and `y`, or neither".into()),
    };
    match input.action {
        ActAction::OpenApp => {
            let app_id = input.app_id.clone().ok_or("open_app requires app_id")?;
            leveler_cua::validate_app_id(&app_id).map_err(|e| e.to_string())?;
            Ok(ActRequest::OpenApp { app_id })
        }
        ActAction::InvokeMenu => {
            let window = input.window.ok_or("invoke_menu requires window")?;
            let path = input.path.clone().ok_or("invoke_menu requires path")?;
            leveler_cua::validate_menu_path(&path).map_err(|e| e.to_string())?;
            Ok(ActRequest::InvokeMenu { window, path })
        }
        ActAction::SetWindowFrame => {
            let window = input.window.ok_or("set_window_frame requires window")?;
            let origin = point.ok_or("set_window_frame requires x and y")?;
            let bounds = leveler_cua::Bounds {
                x: origin.x,
                y: origin.y,
                width: f64::from(input.width.ok_or("set_window_frame requires width")?),
                height: f64::from(input.height.ok_or("set_window_frame requires height")?),
            };
            leveler_cua::validate_frame(bounds).map_err(|e| e.to_string())?;
            Ok(ActRequest::SetWindowFrame { window, bounds })
        }
        ActAction::ActivateApp => {
            let pid = input.pid.ok_or("activate_app needs `pid`")?;
            Ok(ActRequest::ActivateApp { pid })
        }
        ActAction::FocusWindow => {
            let window = input.window.ok_or("focus_window needs `window`")?;
            Ok(ActRequest::FocusWindow { window })
        }
        ActAction::Click => {
            if input.reference.is_some() && point.is_some() {
                return Err("click takes `reference` or `x`/`y`, not both".into());
            }
            if input.reference.is_none() && point.is_none() {
                return Err("click needs `reference` or `x`/`y`".into());
            }
            Ok(ActRequest::Click {
                window: input.window,
                reference: input.reference.clone(),
                point,
                button: match input.button {
                    Button::Left => MouseButton::Left,
                    Button::Right => MouseButton::Right,
                },
                count: input.count,
            })
        }
        ActAction::Drag => Ok(ActRequest::Drag {
            window: input.window.ok_or("drag needs `window`")?,
            start: point.ok_or("drag needs both `x` and `y`")?,
            end: Point {
                x: input.end_x.ok_or("drag needs `end_x`")?,
                y: input.end_y.ok_or("drag needs `end_y`")?,
            },
        }),
        ActAction::Type => Ok(ActRequest::Type {
            window: input.window,
            reference: input.reference.clone(),
            text: input
                .text
                .clone()
                .filter(|text| !text.is_empty())
                .ok_or("type needs non-empty `text`")?,
            submit: input.submit,
        }),
        ActAction::Key => Ok(ActRequest::Key {
            window: input.window.ok_or("key needs `window`")?,
            key: input
                .key
                .clone()
                .filter(|key| !key.trim().is_empty())
                .ok_or("key needs `key`")?,
            modifiers: input
                .modifiers
                .iter()
                .copied()
                .map(Modifier::from)
                .collect(),
        }),
        ActAction::Scroll => {
            let dx = input.dx.unwrap_or(0.0);
            let dy = input.dy.unwrap_or(0.0);
            if dx == 0.0 && dy == 0.0 {
                return Err("scroll needs a non-zero `dx` or `dy`".into());
            }
            Ok(ActRequest::Scroll {
                window: input.window.ok_or("scroll needs `window`")?,
                point,
                guard_bounds: None,
                dx,
                dy,
            })
        }
        ActAction::SetValue => Ok(ActRequest::SetValue {
            window: input.window,
            reference: input
                .reference
                .clone()
                .ok_or("set_value needs `reference`")?,
            value: input.value.clone().ok_or("set_value needs `value`")?,
        }),
        ActAction::PerformAction => Ok(ActRequest::PerformAction {
            window: input.window,
            reference: input
                .reference
                .clone()
                .ok_or("perform_action needs `reference`")?,
            action: input
                .accessibility_action
                .clone()
                .filter(|action| !action.trim().is_empty())
                .ok_or("perform_action needs `accessibility_action`")?,
        }),
    }
}

// ── rendering ───────────────────────────────────────────────────────────────

fn availability_output(
    availability: &Availability,
    displays: Result<Vec<u32>, String>,
) -> ToolOutput {
    let mut text = String::new();
    let _ = writeln!(text, "platform: {}", availability.platform);
    let _ = writeln!(text, "supported: {}", availability.supported);
    let _ = writeln!(
        text,
        "interactive_session: {}",
        availability.interactive_session
    );
    let _ = writeln!(
        text,
        "accessibility: {}",
        permission(availability.accessibility)
    );
    let _ = writeln!(
        text,
        "screen_recording: {}",
        permission(availability.screen_recording)
    );
    for note in &availability.notes {
        let _ = writeln!(text, "note: {note}");
    }
    let _ = writeln!(text, "recording_available: {}", displays.is_ok());
    let recording = match displays {
        Ok(ids) => {
            let _ = writeln!(text, "recording_display_ids: {ids:?}");
            json!({"available":true,"display_ids":ids})
        }
        Err(reason) => {
            let _ = writeln!(text, "recording_unavailable: {reason}");
            json!({"available":false,"reason":reason})
        }
    };
    ToolOutput::ok(text).with_metadata(json!({"recording":recording}))
}

fn permission(value: leveler_cua::PermissionState) -> &'static str {
    match value {
        leveler_cua::PermissionState::Granted => "granted",
        leveler_cua::PermissionState::Partial => "partial",
        leveler_cua::PermissionState::Denied => "denied",
        leveler_cua::PermissionState::Unsupported => "unsupported",
        leveler_cua::PermissionState::Unknown => "unknown",
    }
}

fn describe_windows(windows: &[WindowInfo], filter: Option<&str>) -> String {
    if windows.is_empty() {
        return match filter {
            Some(filter) => format!("no windows match {filter:?}"),
            None => "no windows found".to_string(),
        };
    }
    let mut text = format!("{} windows\n", windows.len());
    for window in windows {
        let _ = writeln!(
            text,
            "id={} pid={} app={:?} title={:?} bounds={} on_screen={}{}",
            window.id,
            window.pid,
            window.app,
            window.title,
            describe_bounds(window),
            window.on_screen,
            if window.focused { " focused" } else { "" }
        );
    }
    text
}

fn describe_bounds(window: &WindowInfo) -> String {
    format!(
        "{:.0},{:.0} {:.0}x{:.0}",
        window.bounds.x, window.bounds.y, window.bounds.width, window.bounds.height
    )
}

fn describe_tree(observation: &Observation) -> String {
    let mut text = String::new();
    let _ = writeln!(
        text,
        "window id={} app={:?} title={:?} bounds={} on_screen={}",
        observation.window.id,
        observation.window.app,
        observation.window.title,
        describe_bounds(&observation.window),
        observation.window.on_screen
    );
    let _ = writeln!(
        text,
        "nodes: {} truncated: {}",
        observation.node_count, observation.truncated
    );
    let _ = writeln!(
        text,
        "references expire at the next tree observation in this session"
    );
    render_element(&mut text, &observation.root, 0);
    text
}

fn render_element(text: &mut String, element: &ElementInfo, depth: usize) {
    let _ = write!(text, "{}{}", "  ".repeat(depth), element.role);
    if let Some(title) = element.title.as_deref().filter(|title| !title.is_empty()) {
        let _ = write!(text, " {title:?}");
    } else if let Some(description) = element
        .description
        .as_deref()
        .filter(|description| !description.is_empty())
    {
        let _ = write!(text, " {description:?}");
    }
    let _ = write!(text, " ref={}", element.reference);
    if let Some(value) = element.value.as_deref().filter(|value| !value.is_empty()) {
        let _ = write!(text, " value={value:?}");
    }
    if let Some(identifier) = element
        .identifier
        .as_deref()
        .filter(|identifier| !identifier.is_empty())
    {
        let _ = write!(text, " id={identifier:?}");
    }
    if !element.actions.is_empty() {
        let _ = write!(text, " actions=[{}]", element.actions.join(","));
    }
    if let Some(bounds) = element.bounds {
        let _ = write!(
            text,
            " bounds={:.0},{:.0} {:.0}x{:.0}",
            bounds.x, bounds.y, bounds.width, bounds.height
        );
    }
    if element.enabled == Some(false) {
        let _ = write!(text, " disabled");
    }
    if element.focused == Some(true) {
        let _ = write!(text, " focused");
    }
    text.push('\n');
    for child in &element.children {
        render_element(text, child, depth + 1);
    }
}

fn describe_outcome(outcome: &ActOutcome) -> String {
    let mut text = String::new();
    let _ = writeln!(text, "action: {}", outcome.action);
    let _ = writeln!(text, "target: {}", outcome.target);
    let _ = writeln!(text, "status: {}", status(outcome.status));
    let _ = writeln!(text, "detail: {}", outcome.detail);
    if let Some(window) = &outcome.window {
        let _ = writeln!(
            text,
            "window: id={} title={:?} bounds={} on_screen={}{}",
            window.id,
            window.title,
            describe_bounds(window),
            window.on_screen,
            if window.focused { " focused" } else { "" }
        );
    } else {
        let _ = writeln!(text, "window: closed or no longer present");
    }
    if let Some(app) = &outcome.frontmost_app {
        let _ = writeln!(text, "frontmost: {:?} pid={}", app.name, app.pid);
    }
    text
}

fn status(value: ActStatus) -> &'static str {
    match value {
        ActStatus::Applied => "applied (verified by a fresh observation)",
        ActStatus::CalledOnly => "called_only (the platform accepted it; no effect was verified)",
        ActStatus::Unchanged => "unchanged (the observed state did not change)",
        ActStatus::Unknown => {
            "unknown (the platform accepted it; the result could not be observed)"
        }
    }
}

fn base64_encode(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

async fn blocking_raw<T, F>(operation: F) -> leveler_cua::CuaResult<T>
where
    F: FnOnce() -> leveler_cua::CuaResult<T> + Send + 'static,
    T: Send + 'static,
{
    match tokio::task::spawn_blocking(operation).await {
        Ok(result) => result,
        Err(error) => Err(leveler_cua::CuaError::Backend {
            backend: "tool",
            detail: format!("desktop worker join failed: {error}"),
        }),
    }
}

// A dropped async call does not stop spawn_blocking. Fence the native
// request on drop, including when the caller disappears before dispatch.
pub(super) struct CancelBridge {
    pub(super) cancel: Arc<AtomicBool>,
    watcher: tokio::task::JoinHandle<()>,
}

impl CancelBridge {
    pub(super) fn new(cancellation: CancellationToken) -> Self {
        let cancel = Arc::new(AtomicBool::new(cancellation.is_cancelled()));
        let flag = cancel.clone();
        let watcher = tokio::spawn(async move {
            cancellation.cancelled().await;
            flag.store(true, Ordering::Release);
        });
        Self { cancel, watcher }
    }
}

impl Drop for CancelBridge {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        self.watcher.abort();
    }
}

fn rejected_action(action: Value, message: impl Into<String>) -> ToolOutput {
    action_output(
        action,
        Err(leveler_cua::CuaError::InvalidAction(message.into())),
    )
}

fn action_output(action: Value, result: leveler_cua::CuaResult<ActOutcome>) -> ToolOutput {
    use leveler_cua::CuaError;
    match result {
        Ok(outcome) => ToolOutput::ok(describe_outcome(&outcome)).with_metadata(json!({
            "computer_action": {
                "action": action,
                "status": ComputerActionStatus::from(outcome.status),
                "verified": outcome.status == ActStatus::Applied,
                "window": outcome.window.as_ref().map(|window| window.id),
                "detail": outcome.detail,
            }
        })),
        Err(error) => {
            let status = match &error {
                CuaError::Partial(_) => ComputerActionStatus::Partial,
                CuaError::EffectUnknown(_) => ComputerActionStatus::Unknown,
                CuaError::Cancelled => ComputerActionStatus::Cancelled,
                CuaError::Backend {
                    backend: "tool", ..
                } => ComputerActionStatus::Unknown,
                CuaError::Backend { .. } | CuaError::Timeout(_) => ComputerActionStatus::Error,
                _ => ComputerActionStatus::Rejected,
            };
            ToolOutput::error(error.to_string()).with_metadata(json!({
                "computer_action": {"action":action,"status":status,"verified":false}
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(value: serde_json::Value) -> ActInput {
        serde_json::from_value(value).expect("valid action input")
    }

    #[test]
    fn desktop_observation_is_safe_and_control_is_destructive() {
        let computer = Arc::new(ComputerUse::new());
        assert_eq!(
            ComputerObserveTool::new(computer.clone()).risk(),
            RiskLevel::Safe
        );
        assert_eq!(
            ComputerActTool::new(computer).risk(),
            RiskLevel::Destructive
        );
    }

    #[test]
    fn observation_stays_in_the_canonical_observe_class_but_control_does_not() {
        assert!(crate::registry::OBSERVE_CLASS_TOOLS.contains(&"computer_observe"));
        assert!(!crate::registry::OBSERVE_CLASS_TOOLS.contains(&"computer_act"));
    }

    #[test]
    fn an_approval_prompt_names_the_action_and_target_but_never_the_text() {
        let tool = ComputerActTool::new(Arc::new(ComputerUse::new()));
        let (context, _dir) =
            crate::tools::test_ctx(leveler_execution::PermissionProfile::Assisted, &[]);
        let reason = tool
            .approval_reason(
                &serde_json::json!({
                    "action": "type",
                    "window": 42,
                    "text": "correct horse battery staple",
                }),
                &context,
            )
            .expect("control actions always explain themselves");
        assert!(reason.contains("type"), "{reason}");
        assert!(reason.contains("window 42"), "{reason}");
        assert!(
            !reason.contains("correct"),
            "the prompt leaked typed text: {reason}"
        );
    }

    #[test]
    fn a_click_needs_a_reference_or_a_complete_point_and_not_both() {
        let reference = parse(serde_json::json!({
            "action": "click",
            "reference": "e1-2",
        }));
        assert!(matches!(
            build_request(&reference),
            Ok(ActRequest::Click {
                reference: Some(_),
                point: None,
                ..
            })
        ));

        let point = parse(serde_json::json!({
            "action": "click",
            "window": 7,
            "x": 10.0,
            "y": 20.0,
        }));
        assert!(matches!(
            build_request(&point),
            Ok(ActRequest::Click {
                reference: None,
                point: Some(Point { x: 10.0, y: 20.0 }),
                ..
            })
        ));

        let half = parse(serde_json::json!({
            "action": "click",
            "window": 7,
            "x": 10.0,
        }));
        assert!(build_request(&half).is_err());

        let both = parse(serde_json::json!({
            "action": "click",
            "window": 7,
            "reference": "e1-2",
            "x": 10.0,
            "y": 20.0,
        }));
        assert!(build_request(&both).is_err());
    }

    #[test]
    fn keyboard_and_pointer_actions_require_their_own_fields() {
        let key = parse(serde_json::json!({"action": "key", "window": 7}));
        assert!(build_request(&key).is_err());
        let key = parse(serde_json::json!({
            "action": "key",
            "window": 7,
            "key": "return",
            "modifiers": ["command"],
        }));
        assert!(matches!(
            build_request(&key),
            Ok(ActRequest::Key {
                key,
                modifiers,
                ..
            }) if key == "return" && modifiers == vec![Modifier::Command]
        ));

        let still = parse(serde_json::json!({"action": "scroll", "window": 7}));
        assert!(build_request(&still).is_err());
        let scroll = parse(serde_json::json!({
            "action": "scroll",
            "window": 7,
            "dy": -3.0,
        }));
        assert!(matches!(
            build_request(&scroll),
            Ok(ActRequest::Scroll { dy: -3.0, .. })
        ));
    }

    #[test]
    fn semantic_actions_name_the_element_and_the_value() {
        let set = parse(serde_json::json!({
            "action": "set_value",
            "reference": "e1-2",
            "value": "",
        }));
        assert!(matches!(
            build_request(&set),
            Ok(ActRequest::SetValue { value, .. }) if value.is_empty()
        ));

        let perform = parse(serde_json::json!({
            "action": "perform_action",
            "reference": "e1-2",
        }));
        assert!(build_request(&perform).is_err());
        let perform = parse(serde_json::json!({
            "action": "perform_action",
            "reference": "e1-2",
            "accessibility_action": "AXPress",
        }));
        assert!(matches!(
            build_request(&perform),
            Ok(ActRequest::PerformAction { action, .. }) if action == "AXPress"
        ));
    }

    #[test]
    fn missing_value_does_not_clear_an_element() {
        let missing = parse(serde_json::json!({"action":"set_value","reference":"e1-2"}));
        assert!(build_request(&missing).is_err());
    }

    #[test]
    fn action_schema_separates_targets_and_refuses_ignored_fields() {
        use serde_json::json;
        let tool = ComputerActTool::new(Arc::new(ComputerUse::new()));
        let validator = jsonschema::validator_for(&tool.input_schema()).unwrap();
        for valid in [
            json!({"action":"activate_app","pid":1}),
            json!({"action":"focus_window","window":1,"activate":true}),
            json!({"action":"set_value","reference":"e1-2","value":""}),
            json!({"action":"perform_action","reference":"e1-2","accessibility_action":"AXPress"}),
            json!({"action":"click","window":1,"x":-40,"y":400,"count":3}),
            json!({"action":"click","reference":"e1-2","button":"right"}),
            json!({"action":"type","reference":"e1-2","text":" "}),
            json!({"action":"type","window":1,"text":"a","submit":true}),
            json!({"action":"key","window":1,"key":"a","modifiers":["command"]}),
            json!({"action":"scroll","window":1,"dx":-3}),
            json!({"action":"scroll","window":1,"x":0,"y":30,"dx":0,"dy":2}),
        ] {
            assert!(validator.is_valid(&valid), "{valid}");
            assert!(build_request(&parse(valid)).is_ok());
        }
        for invalid in [
            json!({"action":"activate_app","pid":0}),
            json!({"action":"activate_app","pid":1,"window":2}),
            json!({"action":"focus_window","window":0}),
            json!({"action":"set_value","reference":"e1-2"}),
            json!({"action":"set_value","reference":"e1-2","value":null}),
            json!({"action":"perform_action","reference":"e1-2","accessibility_action":" "}),
            json!({"action":"click","window":1,"reference":"e1-2","x":10,"y":10}),
            json!({"action":"click","x":1,"y":2}),
            json!({"action":"click","reference":"e1-2","count":4}),
            json!({"action":"click","reference":"e1-2","count":0}),
            json!({"action":"click","reference":""}),
            json!({"action":"click","reference":"e1-2","submit":false}),
            json!({"action":"type","text":"a"}),
            json!({"action":"type","window":1,"text":""}),
            json!({"action":"key","window":1,"key":"  "}),
            json!({"action":"scroll","window":1,"dx":0,"dy":0}),
            json!({"action":"scroll","window":1,"dx":0.1}),
            json!({"action":"scroll","window":1,"dx":1,"x":10}),
        ] {
            assert!(!validator.is_valid(&invalid), "{invalid}");
        }
    }

    #[test]
    fn observe_schema_scopes_fields_and_limits() {
        use serde_json::json;
        let tool = ComputerObserveTool::new(Arc::new(ComputerUse::new()));
        let validator = jsonschema::validator_for(&tool.input_schema()).unwrap();
        for valid in [
            json!({"action":"availability"}),
            json!({"action":"apps"}),
            json!({"action":"windows","app":"app"}),
            json!({"action":"tree","window":1,"depth":8,"max_nodes":20}),
            json!({"action":"screenshot","window":7}),
            json!({"action":"screenshot"}),
        ] {
            assert!(validator.is_valid(&valid), "{valid}");
        }
        for invalid in [
            json!({"action":"tree"}),
            json!({"action":"tree","window":3,"depth":9}),
            json!({"action":"tree","window":3,"max_nodes":801}),
            json!({"action":"tree","window":3,"max_nodes":19}),
            json!({"action":"windows","window":3}),
            json!({"action":"screenshot","app":"app"}),
            json!({"action":"screenshot","window":null}),
        ] {
            assert!(!validator.is_valid(&invalid), "{invalid}");
        }
    }

    #[tokio::test]
    async fn pre_cancelled_action_reports_cancellation_before_reference_resolution() {
        let tool = ComputerActTool::new(Arc::new(ComputerUse::new()));
        let (context, _dir) =
            crate::tools::test_ctx(leveler_execution::PermissionProfile::Assisted, &[]);
        let token = CancellationToken::new();
        token.cancel();
        let output = tool
            .execute(
                serde_json::json!({"action":"click","reference":"never-issued"}),
                context,
                token,
            )
            .await
            .unwrap();
        assert!(output.is_error);
        assert_eq!(
            output.metadata["computer_action"]["status"], "cancelled",
            "{}",
            output.content
        );
    }

    #[test]
    fn observation_consent_covers_private_data_and_is_bound_to_the_exact_call() {
        let computer = Arc::new(ComputerUse::new());
        let observe = ComputerObserveTool::new(computer.clone());
        let (ctx, _dir) =
            crate::tools::test_ctx(leveler_execution::PermissionProfile::Assisted, &[]);
        assert!(
            observe
                .approval_reason(&json!({"action":"availability"}), &ctx)
                .is_none()
        );
        for action in ["apps", "windows", "tree", "screenshot"] {
            let reason = observe
                .approval_reason(&json!({"action":action,"window":72}), &ctx)
                .unwrap();
            assert!(
                reason.contains("当前模型") && reason.contains("会话"),
                "{reason}"
            );
            if matches!(action, "tree" | "screenshot") {
                assert!(reason.contains("72"), "{reason}");
            }
        }
        assert!(observe.exact_call_consent());
        assert!(ComputerActTool::new(computer).exact_call_consent());
    }

    #[test]
    fn only_a_verified_action_is_evidence_of_an_applied_effect() {
        for status in [
            ActStatus::Applied,
            ActStatus::CalledOnly,
            ActStatus::Unchanged,
            ActStatus::Unknown,
        ] {
            let output = action_output(
                json!("click"),
                Ok(ActOutcome {
                    action: "click".to_string(),
                    target: "test".to_string(),
                    status,
                    detail: "the same description".to_string(),
                    window: None,
                    frontmost_app: None,
                }),
            );
            let facts = &output.metadata["computer_action"];
            assert_eq!(facts["status"], json!(status));
            assert_eq!(facts["verified"], status == ActStatus::Applied);
        }
        use leveler_cua::CuaError;
        for (error, status) in [
            (CuaError::Partial("".into()), "partial"),
            (CuaError::EffectUnknown("".into()), "unknown"),
            (CuaError::Cancelled, "cancelled"),
            (CuaError::WindowNotFound(12), "rejected"),
            (CuaError::Timeout("".into()), "error"),
        ] {
            let output = action_output(json!("type"), Err(error));
            assert!(output.is_error);
            assert_eq!(output.metadata["computer_action"]["status"], status);
            assert_eq!(output.metadata["computer_action"]["verified"], false);
        }
    }

    #[tokio::test]
    async fn dropped_and_cancelled_callers_signal_the_native_request() {
        let token = CancellationToken::new();
        let bridge = CancelBridge::new(token.clone());
        let flag = bridge.cancel.clone();
        drop(bridge);
        assert!(flag.load(Ordering::Acquire));
        let bridge = CancelBridge::new(token.clone());
        token.cancel();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while !bridge.cancel.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[test]
    fn drag_requires_a_window_and_two_complete_points() {
        let tool = ComputerActTool::new(Arc::new(ComputerUse::new()));
        let validator = jsonschema::validator_for(&tool.input_schema()).unwrap();
        let drag = json!({"action":"drag","window":7,"x":-120,"y":1,"end_x":-5,"end_y":5});
        assert!(validator.is_valid(&drag));
        for field in ["window", "x", "y", "end_x", "end_y"] {
            let mut incomplete = drag.clone();
            incomplete.as_object_mut().unwrap().remove(field);
            assert!(!validator.is_valid(&incomplete), "{field}");
        }
        assert!(matches!(
            build_request(&parse(drag.clone())),
            Ok(ActRequest::Drag {
                window: 7,
                start: Point { x: -120.0, y: 1.0 },
                end: Point { x: -5.0, y: 5.0 },
            })
        ));
        let mut ambiguous = drag;
        ambiguous["reference"] = json!("e1-1");
        assert!(!validator.is_valid(&ambiguous));
    }

    #[tokio::test]
    #[cfg(any(target_os = "macos", windows))]
    async fn availability_reports_a_recording_preflight_without_capture() {
        let tool = ComputerObserveTool::new(Arc::new(ComputerUse::new()));
        let (context, _dir) =
            crate::tools::test_ctx(leveler_execution::PermissionProfile::Assisted, &[]);
        let output = tool
            .execute(
                json!({"action":"availability"}),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let info = &output.metadata["recording"];
        assert!(info["available"].is_boolean());
        assert!(output.content.contains("recording_available:"));
        if info["available"] == true {
            assert!(info["display_ids"].is_array());
            assert!(output.content.contains("recording_display_ids:"));
        } else {
            assert!(info["reason"].is_string());
        }
    }

    #[test]
    fn processed_pixels_map_to_screen_points_from_a_negative_origin_on_each_axis() {
        let bounds = leveler_cua::Bounds {
            x: -980.5,
            y: -421.0,
            width: 1024.0,
            height: 501.0,
        };
        let screenshot = leveler_cua::Screenshot {
            capture_id: Some("capture_fixture".into()),
            bounds,
            png: vec![],
            width: 2048,
            height: 1002,
            scale: 2.0,
            target: "fixture".to_string(),
            window: Some(WindowInfo {
                id: 8,
                pid: 42,
                app: "test".into(),
                title: "test".into(),
                bounds,
                on_screen: true,
                focused: true,
            }),
        };
        let processed = leveler_media::ProcessedImage {
            width: 1020,
            height: 499,
            png: vec![],
        };
        let output = screenshot_output(&screenshot, &processed);
        let map = &output.metadata["screenshot"];
        assert_eq!(map["origin"], json!({"x":-980.5,"y":-421.0}));
        assert_eq!(map["window"], 8);
        assert_eq!(map["capture_id"], "capture_fixture");
        assert_eq!(map["width"], 1020);
        assert_eq!(map["height"], 499);
        assert_eq!(map["scale_x"], 1020.0 / 1024.0);
        assert_eq!(map["scale_y"], 499.0 / 501.0);
        assert!(output.content.contains("origin"));
        assert!(output.content.contains("scale_y"));
    }

    #[tokio::test]
    async fn invalid_action_is_structurally_rejected_without_echoing_arbitrary_input() {
        let tool = ComputerActTool::new(Arc::new(ComputerUse::new()));
        let (context, _dir) =
            crate::tools::test_ctx(leveler_execution::PermissionProfile::Assisted, &[]);
        for input in [
            json!({"action":"set_value","reference":"never-issued"}),
            json!({"action":"private-marker"}),
        ] {
            let output = tool
                .execute(input, context.clone(), CancellationToken::new())
                .await
                .unwrap();
            assert!(output.is_error);
            assert_eq!(output.metadata["computer_action"]["status"], "rejected");
            assert_eq!(
                serde_json::from_value::<ComputerActionStatus>(
                    output.metadata["computer_action"]["status"].clone()
                )
                .unwrap(),
                ComputerActionStatus::Rejected,
            );
            assert_eq!(output.metadata["computer_action"]["verified"], false);
            assert!(!output.metadata.to_string().contains("private-marker"));
        }
    }

    #[test]
    fn desktop_extensions_require_explicit_targets_and_valid_coordinates() {
        let capture = "capture_00000000000000000000000000000001_0000000000000001";
        let app = if cfg!(windows) {
            "Test.App_123abc!Test"
        } else {
            "com.example.App"
        };
        for input in [
            json!({"action":"set_window_frame","window":2,"x":-100,"y":50,"width":640,"height":500}),
            json!({"action":"invoke_menu","window":2,"path":["File","Open…"],"activate":true}),
            json!({"action":"open_app","app_id":app}),
            json!({"action":"click","window":2,"capture_id":capture,"x":20,"y":80}),
            json!({"action":"drag","window":2,"capture_id":capture,"x":20,"y":80,"end_x":22,"end_y":40}),
        ] {
            assert!(ACT_VALIDATOR.is_valid(&input), "schema rejected {input}");
            if ComputerUse::platform_supported() {
                build_request(&parse(input)).unwrap();
            }
        }
        for input in [
            json!({"action":"open_app","app_id":"/tmp/example.app"}),
            json!({"action":"open_app","app_id":app,"pid":3}),
            json!({"action":"invoke_menu","window":2,"path":["File"," Close"]}),
            json!({"action":"invoke_menu","window":2,"path":["File","Close\n"]}),
            json!({"action":"invoke_menu","window":2,"path":[]}),
            json!({"action":"invoke_menu","window":2,"path":["File"],"pid":3}),
            json!({"action":"set_window_frame","window":2,"x":0,"y":1,"width":0,"height":1}),
            json!({"action":"set_window_frame","window":2,"x":0.2,"y":1,"width":10,"height":1}),
            json!({"action":"set_window_frame","window":2,"x":100001,"y":1,"width":10,"height":1}),
            json!({"action":"click","window":2,"reference":"e1-1","capture_id":capture}),
            json!({"action":"click","window":2,"x":-1,"y":1,"capture_id":capture}),
            json!({"action":"click","window":2,"x":1,"y":1,"capture_id":"other"}),
            json!({"action":"drag","window":2,"capture_id":capture,"x":20,"y":80,"end_x":-1,"end_y":40}),
        ] {
            assert!(!ACT_VALIDATOR.is_valid(&input), "schema accepted {input}");
        }
    }
}
