//! The MCP tools, each turned into requests to the app's automation hooks
//! (crate::HOST_METHODS). Coordinates are in the app's points, the same as
//! `get_layout` reports.

use std::time::Duration;

use egui_plugin::plugin::Host;
use serde_json::{Value, json};

use crate::recording::{self, Recording};

/// Calls the app: `host.call`, or a stand-in in tests.
pub type Call = Box<dyn Fn(&str, Value) -> Result<Value, String> + Send>;

/// While recording, the pointer glides to where it goes (FR-45): this many
/// points per frame, within these frame counts.
const GLIDE_POINTS_PER_FRAME: f64 = 22.0;
const GLIDE_FRAMES: (usize, usize) = (8, 40);
/// While recording, text is typed at this pace unless the agent says otherwise.
const RECORDING_TYPING_MS: u64 = 45;

pub struct Tools {
    call: Call,
    app: &'static str,
    /// Where the simulated pointer is, as far as this server knows.
    pointer: Option<(f64, f64)>,
    recording: Option<Recording>,
    connected: bool,
}

impl Tools {
    pub fn new(host: Host, app: &'static str) -> Self {
        Self::with_call(Box::new(move |method, params| host.call(method, params)), app)
    }

    pub fn with_call(call: Call, app: &'static str) -> Self {
        Self { call, app, pointer: None, recording: None, connected: false }
    }

    fn app(&self, method: &str, params: Value) -> Result<Value, String> {
        (self.call)(method, params)
    }

    /// An agent connected: the app shows its MCP badge (FR-44).
    pub fn connected(&mut self) {
        if !self.connected {
            self.connected = true;
            let _ = self.app("status.set", json!({ "connected": true }));
        }
    }

    /// The agent went away: finish a recording, then close the app, which
    /// an MCP stdio server does when its client closes its input.
    pub fn disconnected(&mut self) {
        if let Some(recording) = self.recording.take() {
            let _ = recording::stop(&*self.call, recording);
        }
        self.connected = false;
        let _ = self.app("status.set", json!({ "connected": false, "recording": false }));
        let _ = self.app("app.quit", json!({}));
    }

    /// Runs a tool; the answer is an MCP tool result.
    pub fn call(&mut self, name: &str, args: &Value) -> Value {
        match self.run(name, args) {
            Ok(Answer::Json(value)) => json!({
                "content": [{ "type": "text", "text": value.to_string() }],
                "isError": false,
            }),
            Ok(Answer::Image { png, width, height }) => json!({
                "content": [
                    { "type": "image", "data": png, "mimeType": "image/png" },
                    { "type": "text", "text": format!("Screenshot, {width} × {height} pixels.") },
                ],
                "isError": false,
            }),
            Err(error) => json!({ "content": [{ "type": "text", "text": error }], "isError": true }),
        }
    }

    fn run(&mut self, name: &str, args: &Value) -> Result<Answer, String> {
        let num = |key: &str| args.get(key).and_then(Value::as_f64).ok_or(format!("{name} needs \"{key}\""));
        let modifiers = args.get("modifiers").cloned().unwrap_or_else(|| json!({}));
        let button = args.get("button").and_then(Value::as_str).unwrap_or("primary").to_owned();
        let answer = match name {
            "get_state" => self.app("state.get", json!({}))?,
            "list_commands" => self.app("commands.list", json!({}))?,
            "run_command" => {
                let id = args.get("id").and_then(Value::as_str).ok_or("run_command needs \"id\"")?;
                let params = args.get("params").cloned().unwrap_or_else(|| json!({}));
                self.app("command.run", json!({ "id": id, "params": params }))?
            }
            "get_layout" => self.app("layout.get", json!({}))?,
            "screenshot" => {
                let shot = self.app("screenshot", json!({}))?;
                let png = shot.get("png").and_then(Value::as_str).ok_or("the app sent no image")?.to_owned();
                let size = |k: &str| shot.get(k).and_then(Value::as_u64).unwrap_or(0);
                return Ok(Answer::Image { png, width: size("width"), height: size("height") });
            }
            "move_pointer" => {
                self.glide_to(num("x")?, num("y")?)?;
                json!({ "pointer": [num("x")?, num("y")?] })
            }
            "click" => self.click(num("x")?, num("y")?, &button, &modifiers)?,
            "click_part" => {
                let part = args.get("part").and_then(Value::as_str).ok_or("click_part needs \"part\"")?;
                let layout = self.app("layout.get", json!({}))?;
                let rect = layout.get(part).ok_or_else(|| {
                    let parts: Vec<&str> = layout.as_object().map(|o| o.keys().map(String::as_str).collect()).unwrap_or_default();
                    format!("no part \"{part}\" on screen now; parts: {}", parts.join(", "))
                })?;
                let at = |k: &str| rect.get(k).and_then(Value::as_f64).unwrap_or(0.0);
                let (x, y) = (at("x") + at("width") / 2.0, at("y") + at("height") / 2.0);
                self.click(x, y, &button, &modifiers)?
            }
            "drag" => {
                let (from, to) = ((num("from_x")?, num("from_y")?), (num("to_x")?, num("to_y")?));
                self.glide_to(from.0, from.1)?;
                let distance = ((to.0 - from.0).powi(2) + (to.1 - from.1).powi(2)).sqrt();
                let steps = args
                    .get("steps")
                    .and_then(Value::as_u64)
                    .unwrap_or_else(|| ((distance / 12.0) as u64).clamp(6, 90));
                self.input(json!([{
                    "type": "drag", "from": [from.0, from.1], "to": [to.0, to.1], "steps": steps, "button": button,
                }]))?;
                self.pointer = Some(to);
                json!({ "dragged": { "from": [from.0, from.1], "to": [to.0, to.1], "steps": steps } })
            }
            "type_text" => {
                let text = args.get("text").and_then(Value::as_str).ok_or("type_text needs \"text\"")?;
                let default = if self.recording.is_some() { RECORDING_TYPING_MS } else { 0 };
                let delay = args.get("delay_ms").and_then(Value::as_u64).unwrap_or(default);
                self.type_text(text, delay)?;
                json!({ "typed": text.chars().count() })
            }
            "press_key" => {
                let key = args.get("key").and_then(Value::as_str).ok_or("press_key needs \"key\"")?;
                let key = key_name(key);
                self.input(json!([{ "type": "key", "key": key, "modifiers": modifiers }]))?
            }
            "scroll" => {
                let (x, y) = (num("x")?, num("y")?);
                self.glide_to(x, y)?;
                let (dx, dy) = (args.get("dx").and_then(Value::as_f64).unwrap_or(0.0), args.get("dy").and_then(Value::as_f64).unwrap_or(0.0));
                self.input(json!([{ "type": "scroll", "x": x, "y": y, "dx": dx, "dy": dy }]))?
            }
            "wait" => {
                let ms = args.get("ms").and_then(Value::as_u64).unwrap_or(500).min(60_000);
                std::thread::sleep(Duration::from_millis(ms));
                json!({ "waited_ms": ms })
            }
            "start_recording" => {
                if self.recording.is_some() {
                    return Err("already recording: call stop_recording first".into());
                }
                let path = args.get("path").and_then(Value::as_str);
                let fps = args.get("fps").and_then(Value::as_u64).unwrap_or(30).clamp(1, 60) as u32;
                let recording = recording::start(&*self.call, self.app, path, fps)?;
                let answer = json!({ "recording": recording.path.display().to_string(), "fps": fps });
                self.recording = Some(recording);
                answer
            }
            "stop_recording" => {
                let recording = self.recording.take().ok_or("not recording")?;
                recording::stop(&*self.call, recording)?
            }
            other => return Err(format!("unknown tool {other}")),
        };
        Ok(Answer::Json(answer))
    }

    fn input(&self, events: Value) -> Result<Value, String> {
        self.app("input.send", json!({ "events": events }))
    }

    /// Moves the pointer there: gliding while recording (FR-45), else at once.
    fn glide_to(&mut self, x: f64, y: f64) -> Result<(), String> {
        let path = match (self.recording.is_some(), self.pointer) {
            (true, Some(from)) => glide(from, (x, y)),
            _ => vec![(x, y)],
        };
        let events: Vec<Value> = path.iter().map(|&(x, y)| json!({ "type": "move", "x": x, "y": y })).collect();
        self.input(Value::Array(events))?;
        self.pointer = Some((x, y));
        Ok(())
    }

    fn click(&mut self, x: f64, y: f64, button: &str, modifiers: &Value) -> Result<Value, String> {
        self.glide_to(x, y)?;
        self.input(json!([{ "type": "click", "x": x, "y": y, "button": button, "modifiers": modifiers }]))?;
        if self.recording.is_some() {
            // Let the click ring show before whatever comes next.
            std::thread::sleep(Duration::from_millis(250));
        }
        Ok(json!({ "clicked": [x, y] }))
    }

    /// Types `text`; a newline presses Enter. With a delay, one character at
    /// a time, like a person typing.
    fn type_text(&self, text: &str, delay_ms: u64) -> Result<(), String> {
        let mut events = Vec::new();
        let flush = |events: &mut Vec<Value>| -> Result<(), String> {
            if !events.is_empty() {
                self.input(Value::Array(std::mem::take(events)))?;
            }
            Ok(())
        };
        if delay_ms == 0 {
            for (i, line) in text.split('\n').enumerate() {
                if i > 0 {
                    events.push(json!({ "type": "key", "key": "Enter" }));
                }
                if !line.is_empty() {
                    events.push(json!({ "type": "text", "text": line }));
                }
            }
            return flush(&mut events);
        }
        for c in text.chars() {
            let event = if c == '\n' {
                json!({ "type": "key", "key": "Enter" })
            } else {
                json!({ "type": "text", "text": c.to_string() })
            };
            events.push(event);
            flush(&mut events)?;
            std::thread::sleep(Duration::from_millis(delay_ms));
        }
        Ok(())
    }
}

/// The name egui knows a key by. Version 0.1.0 told agents the digits are
/// `Num0`-`Num9`, which egui doesn't accept: they become `0`-`9`.
fn key_name(name: &str) -> &str {
    match name.strip_prefix("Num") {
        Some(digit) if digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit() => digit,
        _ => name,
    }
}

enum Answer {
    Json(Value),
    Image { png: String, width: u64, height: u64 },
}

/// Points from `from` to `to`, eased in and out, one per frame (FR-45: the
/// pointer glides between points). The last point is `to`.
pub fn glide(from: (f64, f64), to: (f64, f64)) -> Vec<(f64, f64)> {
    let distance = ((to.0 - from.0).powi(2) + (to.1 - from.1).powi(2)).sqrt();
    if distance < 1.0 {
        return vec![to];
    }
    let frames = ((distance / GLIDE_POINTS_PER_FRAME).ceil() as usize).clamp(GLIDE_FRAMES.0, GLIDE_FRAMES.1);
    (1..=frames)
        .map(|i| {
            let t = i as f64 / frames as f64;
            let e = t * t * (3.0 - 2.0 * t); // smoothstep
            (from.0 + (to.0 - from.0) * e, from.1 + (to.1 - from.1) * e)
        })
        .collect()
}

fn schema(properties: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": properties, "required": required })
}

/// The tools, for `tools/list`.
pub fn list() -> Value {
    let point = json!({ "type": "number" });
    let modifiers = json!({
        "type": "object",
        "description": "Keys held down",
        "properties": { "ctrl": { "type": "boolean" }, "shift": { "type": "boolean" }, "alt": { "type": "boolean" } },
    });
    let button = json!({ "type": "string", "enum": ["primary", "secondary", "middle"], "description": "Default primary" });
    let tool = |name: &str, description: &str, input: Value| json!({ "name": name, "description": description, "inputSchema": input });
    json!([
        tool("get_state", "The app's state: open folder and file, text, cursor and selection, view, sidebar, find bar, unsaved files, open windows, settings, window size.", schema(json!({}), &[])),
        tool("list_commands", "Every command run_command takes: id, what it does, its params.", schema(json!({}), &[])),
        tool("run_command", "Run an app command by id: the same action as a menu item, button or shortcut (see list_commands).",
            schema(json!({ "id": { "type": "string" }, "params": { "type": "object" } }), &["id"])),
        tool("get_layout", "Where the main parts of the window are now (points): name → {x, y, width, height}. Use with click_part or the pointer tools.", schema(json!({}), &[])),
        tool("screenshot", "A PNG of the app window as it is now.", schema(json!({}), &[])),
        tool("move_pointer", "Move the pointer to x, y (points). Hovering shows tooltips and highlights.",
            schema(json!({ "x": point, "y": point }), &["x", "y"])),
        tool("click", "Click at x, y (points).",
            schema(json!({ "x": point, "y": point, "button": button, "modifiers": modifiers }), &["x", "y"])),
        tool("click_part", "Click the middle of a part named by get_layout (e.g. view_editor, menu_button).",
            schema(json!({ "part": { "type": "string" }, "button": button, "modifiers": modifiers }), &["part"])),
        tool("drag", "Press at from_x, from_y, move to to_x, to_y and let go (points).",
            schema(json!({ "from_x": point, "from_y": point, "to_x": point, "to_y": point, "steps": { "type": "integer", "description": "Moves in between (default: by distance)" }, "button": button }), &["from_x", "from_y", "to_x", "to_y"])),
        tool("type_text", "Type text where the keyboard focus is (e.g. the editor after run_command editor.select). A newline presses Enter. While recording it types like a person (45 ms a character) unless delay_ms says otherwise.",
            schema(json!({ "text": { "type": "string" }, "delay_ms": { "type": "integer" } }), &["text"])),
        tool("press_key", "Press and release a key, e.g. S with {ctrl: true} to save. Names: A-Z, 0-9, Enter, Escape, Tab, Backspace, Delete, ArrowUp/Down/Left/Right, Home, End, PageUp, PageDown, F1-F12, Backslash, Comma…",
            schema(json!({ "key": { "type": "string" }, "modifiers": modifiers }), &["key"])),
        tool("scroll", "Scroll at x, y by dx, dy points (positive dy shows content further up).",
            schema(json!({ "x": point, "y": point, "dx": point, "dy": point }), &["x", "y"])),
        tool("wait", "Wait, e.g. for an animation or to pace a recording (default 500 ms, at most 60000).",
            schema(json!({ "ms": { "type": "integer" } }), &[])),
        tool("start_recording", "Record the app window to an MP4 video (H.264, 30 fps) with the system's ffmpeg. The agent's pointer is drawn and glides; the MCP badge is hidden. Default path: ~/Videos/<app>-<date>-<time>.mp4.",
            schema(json!({ "path": { "type": "string", "description": "Where to save the .mp4" }, "fps": { "type": "integer", "description": "Default 30" } }), &[])),
        tool("stop_recording", "Stop recording; returns the video's path, length and size.", schema(json!({}), &[])),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// What the stand-in app was asked: (method, params).
    type Log = Arc<Mutex<Vec<(String, Value)>>>;

    /// Tools talking to a stand-in app that records what it was asked.
    fn tools() -> (Tools, Log) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let seen = log.clone();
        let call: Call = Box::new(move |method, params| {
            seen.lock().unwrap().push((method.to_owned(), params.clone()));
            Ok(match method {
                "layout.get" => json!({ "view_editor": { "x": 100.0, "y": 50.0, "width": 40.0, "height": 20.0 } }),
                "screenshot" => json!({ "png": "iVBORw0K", "width": 2, "height": 1 }),
                _ => json!({ "ok": true }),
            })
        });
        (Tools::with_call(call, "test-app"), log)
    }

    #[test]
    fn every_tool_has_a_name_a_description_and_a_schema() {
        let list = list();
        let list = list.as_array().unwrap();
        assert_eq!(list.len(), 15);
        for tool in list {
            assert!(tool["name"].as_str().is_some_and(|n| !n.is_empty()));
            assert!(tool["description"].as_str().is_some_and(|d| d.len() > 10));
            assert_eq!(tool["inputSchema"]["type"], "object");
        }
    }

    #[test]
    fn click_part_clicks_the_middle_of_the_part() {
        let (mut tools, log) = tools();
        let answer = tools.call("click_part", &json!({ "part": "view_editor" }));
        assert_eq!(answer["isError"], false);
        let log = log.lock().unwrap();
        let input = log.iter().rfind(|(m, _)| m == "input.send").unwrap();
        assert_eq!(input.1["events"][0]["type"], "click");
        assert_eq!((input.1["events"][0]["x"].as_f64(), input.1["events"][0]["y"].as_f64()), (Some(120.0), Some(60.0)));
    }

    #[test]
    fn unknown_parts_and_tools_are_errors_with_the_reason() {
        let (mut tools, _) = tools();
        let answer = tools.call("click_part", &json!({ "part": "nope" }));
        assert_eq!(answer["isError"], true);
        assert!(answer["content"][0]["text"].as_str().unwrap().contains("parts: view_editor"));
        assert_eq!(tools.call("fly", &json!({}))["isError"], true);
        assert_eq!(tools.call("click", &json!({ "x": 1 }))["content"][0]["text"], "click needs \"y\"");
    }

    #[test]
    fn a_screenshot_is_an_image() {
        let (mut tools, _) = tools();
        let answer = tools.call("screenshot", &json!({}));
        assert_eq!(answer["content"][0]["type"], "image");
        assert_eq!(answer["content"][0]["mimeType"], "image/png");
        assert_eq!(answer["content"][0]["data"], "iVBORw0K");
    }

    #[test]
    fn newlines_press_enter() {
        let (mut tools, log) = tools();
        tools.call("type_text", &json!({ "text": "a\nb" }));
        let log = log.lock().unwrap();
        let events = &log.last().unwrap().1["events"];
        assert_eq!(events, &json!([
            { "type": "text", "text": "a" },
            { "type": "key", "key": "Enter" },
            { "type": "text", "text": "b" },
        ]));
    }

    #[test]
    fn digit_keys_go_by_the_names_egui_knows() {
        let (mut tools, log) = tools();
        let modifiers = json!({ "ctrl": true, "alt": true });
        for (asked, sent) in
            [("Num0", "0"), ("Num9", "9"), ("1", "1"), ("Numpad1", "Numpad1"), ("NumLock", "NumLock"), ("S", "S")]
        {
            let answer = tools.call("press_key", &json!({ "key": asked, "modifiers": modifiers }));
            assert_eq!(answer["isError"], false);
            let log = log.lock().unwrap();
            assert_eq!(log.last().unwrap().1["events"], json!([{ "type": "key", "key": sent, "modifiers": modifiers }]));
        }
    }

    #[test]
    fn the_pointer_glides_eased_and_ends_on_target() {
        let path = glide((0.0, 0.0), (220.0, 0.0));
        assert_eq!(path.len(), 10);
        assert_eq!(*path.last().unwrap(), (220.0, 0.0));
        // Eased: small steps at both ends, bigger in the middle.
        let step = |i: usize| path[i].0 - if i == 0 { 0.0 } else { path[i - 1].0 };
        assert!(step(0) < step(5) && step(9) < step(5));
        assert_eq!(glide((5.0, 5.0), (5.2, 5.0)), vec![(5.2, 5.0)]);
        assert_eq!(glide((0.0, 0.0), (5000.0, 0.0)).len(), GLIDE_FRAMES.1);
    }

    #[test]
    fn connecting_and_disconnecting_set_the_badge_once() {
        let (mut tools, log) = tools();
        tools.connected();
        tools.connected();
        tools.disconnected();
        let log = log.lock().unwrap();
        let status: Vec<&Value> = log.iter().filter(|(m, _)| m == "status.set").map(|(_, p)| p).collect();
        assert_eq!(status, vec![&json!({ "connected": true }), &json!({ "connected": false, "recording": false })]);
        assert_eq!(log.last().unwrap().0, "app.quit", "then the app closes");
    }
}
