//! System / app / mic audio plan and Pulse/PipeWire capture session.
//!
//! `wf-recorder -a` accepts a single source. We resolve the user intent into one
//! capture source name: either an existing monitor/input, or a temporary null-sink
//! mix built with `pactl` modules (torn down on stop/Drop; scavenged on next start).

use std::process::Command;

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Domain
// ---------------------------------------------------------------------------

/// How system (playback) audio is captured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SystemAudioMode {
    #[default]
    Off,
    /// Everything playing on a sink (default or named).
    All,
    /// A single application's sink-input (matched by name).
    App,
}

impl SystemAudioMode {
    pub fn as_str(self) -> &'static str {
        match self {
            SystemAudioMode::Off => "off",
            SystemAudioMode::All => "all",
            SystemAudioMode::App => "app",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "false" | "0" => Some(Self::Off),
            "all" | "system" | "pc" | "true" | "1" => Some(Self::All),
            "app" | "application" => Some(Self::App),
            _ => None,
        }
    }
}

/// User-facing audio intent for one recording session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AudioPlan {
    #[serde(default)]
    pub system: SystemAudioMode,
    /// Sink name for [`SystemAudioMode::All`]. Empty / None → default sink.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sink: Option<String>,
    /// Application name match for [`SystemAudioMode::App`] (`application.name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Record a microphone input.
    #[serde(default)]
    pub mic: bool,
    /// Mic source name. Empty / None → default input source (not a `.monitor`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mic_device: Option<String>,
}

impl AudioPlan {
    pub fn off() -> Self {
        Self::default()
    }

    /// Legacy checkbox / `--audio`: system all on default sink, no mic.
    pub fn system_all() -> Self {
        Self {
            system: SystemAudioMode::All,
            ..Self::default()
        }
    }

    pub fn enabled(&self) -> bool {
        self.system != SystemAudioMode::Off || self.mic
    }

    /// Resolve from optional IPC `audio_plan`, legacy `audio` bool, and config.
    pub fn resolve(
        plan: Option<AudioPlan>,
        legacy_audio: Option<bool>,
        config: &crate::config::Config,
    ) -> Self {
        if let Some(p) = plan {
            return p.normalized();
        }
        if let Some(on) = legacy_audio {
            return if on { Self::system_all() } else { Self::off() };
        }
        config.audio_plan()
    }

    pub fn normalized(mut self) -> Self {
        if let Some(s) = self.sink.take() {
            let t = s.trim().to_string();
            self.sink = if t.is_empty() { None } else { Some(t) };
        }
        if let Some(s) = self.app.take() {
            let t = s.trim().to_string();
            self.app = if t.is_empty() { None } else { Some(t) };
        }
        if let Some(s) = self.mic_device.take() {
            let t = s.trim().to_string();
            self.mic_device = if t.is_empty() { None } else { Some(t) };
        }
        if self.system == SystemAudioMode::App && self.app.is_none() {
            // Leave as App; setup will error with a clear message.
        }
        self
    }
}

// ---------------------------------------------------------------------------
// Inventory
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioSinkInfo {
    pub name: String,
    pub description: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioSourceInfo {
    pub name: String,
    pub description: String,
    pub is_default: bool,
    /// True for `*.monitor` (playback monitors), false for real inputs (mics).
    pub is_monitor: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioAppInfo {
    /// Pulse sink-input index / object.serial.
    pub index: u32,
    pub name: String,
    pub media_name: Option<String>,
    pub sink: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AudioInventory {
    pub sinks: Vec<AudioSinkInfo>,
    pub sources: Vec<AudioSourceInfo>,
    pub apps: Vec<AudioAppInfo>,
}

impl AudioInventory {
    pub fn mics(&self) -> impl Iterator<Item = &AudioSourceInfo> {
        self.sources.iter().filter(|s| !s.is_monitor)
    }
}

// ---------------------------------------------------------------------------
// Session (capture source + teardown)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovedApp {
    pub index: u32,
    pub original_sink: String,
}

/// Live Pulse routing created for a recording; must be torn down on stop.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AudioSession {
    /// Source name for `wf-recorder -aDEVICE`.
    pub capture_source: String,
    /// `pactl load-module` ids to unload (reverse order).
    pub module_ids: Vec<u32>,
    pub moved_apps: Vec<MovedApp>,
}

impl AudioSession {
    pub fn is_empty_setup(&self) -> bool {
        self.module_ids.is_empty() && self.moved_apps.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AudioError {
    #[error("pactl not available")]
    PactlMissing,
    #[error("audio: {0}")]
    Message(String),
}

// ---------------------------------------------------------------------------
// PulseCtl abstraction
// ---------------------------------------------------------------------------

/// One row of `pactl list short modules`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PulseModule {
    pub id: u32,
    pub name: String,
    /// Remainder after index and name (sink/source args).
    pub args: String,
}

/// Minimal Pulse/PipeWire control surface (production: `pactl`).
pub trait PulseCtl {
    fn command_exists(&self, binary: &str) -> bool;
    fn default_sink(&mut self) -> Result<String, AudioError>;
    fn default_source(&mut self) -> Result<String, AudioError>;
    fn list_inventory(&mut self) -> Result<AudioInventory, AudioError>;
    fn list_modules(&mut self) -> Result<Vec<PulseModule>, AudioError>;
    fn load_module(&mut self, name: &str, args: &str) -> Result<u32, AudioError>;
    fn unload_module(&mut self, id: u32) -> Result<(), AudioError>;
    fn move_sink_input(&mut self, index: u32, sink: &str) -> Result<(), AudioError>;
}

/// Production adapter using `pactl`.
#[derive(Debug, Default)]
pub struct PactlPulse;

impl PulseCtl for PactlPulse {
    fn command_exists(&self, binary: &str) -> bool {
        Command::new("which")
            .arg(binary)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    fn default_sink(&mut self) -> Result<String, AudioError> {
        let out = run_pactl(&["get-default-sink"])?;
        let s = out.trim().to_string();
        if s.is_empty() {
            Err(AudioError::Message("no default sink".into()))
        } else {
            Ok(s)
        }
    }

    fn default_source(&mut self) -> Result<String, AudioError> {
        let out = run_pactl(&["get-default-source"])?;
        let s = out.trim().to_string();
        if s.is_empty() {
            Err(AudioError::Message("no default source".into()))
        } else {
            Ok(s)
        }
    }

    fn list_inventory(&mut self) -> Result<AudioInventory, AudioError> {
        list_audio_inventory_pactl()
    }

    fn list_modules(&mut self) -> Result<Vec<PulseModule>, AudioError> {
        let text = run_pactl(&["list", "short", "modules"])?;
        Ok(parse_short_modules(&text))
    }

    fn load_module(&mut self, name: &str, args: &str) -> Result<u32, AudioError> {
        let mut cmd = Command::new("pactl");
        cmd.arg("load-module").arg(name);
        if !args.is_empty() {
            for tok in args.split_whitespace() {
                cmd.arg(tok);
            }
        }
        let out = cmd
            .output()
            .map_err(|e| AudioError::Message(format!("pactl load-module: {e}")))?;
        if !out.status.success() {
            return Err(AudioError::Message(format!(
                "pactl load-module {name} failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        s.parse::<u32>()
            .map_err(|_| AudioError::Message(format!("bad module id: {s}")))
    }

    fn unload_module(&mut self, id: u32) -> Result<(), AudioError> {
        let out = Command::new("pactl")
            .args(["unload-module", &id.to_string()])
            .output()
            .map_err(|e| AudioError::Message(format!("pactl unload-module: {e}")))?;
        if !out.status.success() {
            // Best-effort: module may already be gone.
            return Ok(());
        }
        Ok(())
    }

    fn move_sink_input(&mut self, index: u32, sink: &str) -> Result<(), AudioError> {
        let out = Command::new("pactl")
            .args(["move-sink-input", &index.to_string(), sink])
            .output()
            .map_err(|e| AudioError::Message(format!("pactl move-sink-input: {e}")))?;
        if !out.status.success() {
            return Err(AudioError::Message(format!(
                "move-sink-input {index} → {sink}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(())
    }
}

fn run_pactl(args: &[&str]) -> Result<String, AudioError> {
    let out = Command::new("pactl").args(args).output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            AudioError::PactlMissing
        } else {
            AudioError::Message(format!("pactl: {e}"))
        }
    })?;
    if !out.status.success() {
        return Err(AudioError::Message(format!(
            "pactl {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

// ---------------------------------------------------------------------------
// Parse helpers (pure)
// ---------------------------------------------------------------------------

/// Monitor source name for a sink (`{sink}.monitor`).
pub fn sink_monitor_name(sink: &str) -> String {
    format!("{sink}.monitor")
}

/// Parse `pactl list short sinks` lines.
pub fn parse_short_sinks(text: &str) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(idx) = parts.next().and_then(|s| s.parse().ok()) else {
            continue;
        };
        let Some(name) = parts.next() else { continue };
        out.push((idx, name.to_string()));
    }
    out
}

/// Parse `pactl list short sources` → (index, name).
pub fn parse_short_sources(text: &str) -> Vec<(u32, String)> {
    parse_short_sinks(text) // same format
}

/// Parse `pactl list short modules` → id, name, args.
///
/// Format: `<id>\t<name>\t<argument…>`. Args may be empty.
pub fn parse_short_modules(text: &str) -> Vec<PulseModule> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(id) = parts.next().and_then(|s| s.parse().ok()) else {
            continue;
        };
        let Some(name) = parts.next() else { continue };
        let args = parts.collect::<Vec<_>>().join(" ");
        out.push(PulseModule {
            id,
            name: name.to_string(),
            args,
        });
    }
    out
}

/// Pulse module args owned by Hyprcap (null-sinks and loopbacks that mention them).
pub fn is_hyprcap_module_args(args: &str) -> bool {
    args.contains("hyprcap_mix_") || args.contains("hyprcap_app_")
}

/// Parse `pactl list sink-inputs` for app capture.
pub fn parse_sink_inputs(text: &str) -> Vec<AudioAppInfo> {
    let mut apps = Vec::new();
    let mut cur_index: Option<u32> = None;
    let mut cur_sink = String::new();
    let mut cur_app_name: Option<String> = None;
    let mut cur_media: Option<String> = None;

    let flush = |apps: &mut Vec<AudioAppInfo>,
                 idx: &mut Option<u32>,
                 sink: &mut String,
                 app: &mut Option<String>,
                 media: &mut Option<String>| {
        if let Some(i) = idx.take() {
            let name = app
                .take()
                .filter(|s| !s.is_empty())
                .or_else(|| media.clone())
                .unwrap_or_else(|| format!("sink-input-{i}"));
            apps.push(AudioAppInfo {
                index: i,
                name,
                media_name: media.take(),
                sink: std::mem::take(sink),
            });
        } else {
            app.take();
            media.take();
            sink.clear();
        }
    };

    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("Sink Input #") {
            flush(
                &mut apps,
                &mut cur_index,
                &mut cur_sink,
                &mut cur_app_name,
                &mut cur_media,
            );
            cur_index = rest.trim().parse().ok();
            continue;
        }
        if cur_index.is_none() {
            continue;
        }
        if let Some(rest) = t.strip_prefix("Sink:") {
            cur_sink = rest.trim().to_string();
            // Sink may be index; keep raw — we resolve name later if needed.
            continue;
        }
        if let Some(rest) = t.strip_prefix("application.name = ") {
            cur_app_name = Some(unquote_prop(rest));
            continue;
        }
        if let Some(rest) = t.strip_prefix("media.name = ") {
            cur_media = Some(unquote_prop(rest));
            continue;
        }
    }
    flush(
        &mut apps,
        &mut cur_index,
        &mut cur_sink,
        &mut cur_app_name,
        &mut cur_media,
    );
    apps
}

fn unquote_prop(s: &str) -> String {
    let s = s.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        s[1..s.len() - 1].to_string()
    } else {
        s.to_string()
    }
}

/// Build inventory from raw pactl outputs (pure; testable).
pub fn inventory_from_pactl_text(
    sinks_short: &str,
    sources_short: &str,
    sink_inputs: &str,
    default_sink: &str,
    default_source: &str,
    sink_descs: &[(String, String)],
    source_descs: &[(String, String)],
) -> AudioInventory {
    let def_sink = default_sink.trim();
    let def_src = default_source.trim();
    let sinks: Vec<AudioSinkInfo> = parse_short_sinks(sinks_short)
        .into_iter()
        .map(|(_, name)| {
            let description = sink_descs
                .iter()
                .find(|(n, _)| n == &name)
                .map(|(_, d)| d.clone())
                .unwrap_or_else(|| name.clone());
            AudioSinkInfo {
                is_default: name == def_sink,
                name,
                description,
            }
        })
        .collect();

    // Map sink index → name for app.sink field when pactl prints numeric Sink:
    let sink_by_idx: std::collections::HashMap<u32, String> =
        parse_short_sinks(sinks_short).into_iter().collect();

    let sources: Vec<AudioSourceInfo> = parse_short_sources(sources_short)
        .into_iter()
        .map(|(_, name)| {
            let is_monitor = name.ends_with(".monitor");
            let description = source_descs
                .iter()
                .find(|(n, _)| n == &name)
                .map(|(_, d)| d.clone())
                .unwrap_or_else(|| name.clone());
            AudioSourceInfo {
                is_default: name == def_src,
                is_monitor,
                name,
                description,
            }
        })
        .collect();

    let mut apps = parse_sink_inputs(sink_inputs);
    for app in &mut apps {
        if let Ok(idx) = app.sink.parse::<u32>() {
            if let Some(n) = sink_by_idx.get(&idx) {
                app.sink = n.clone();
            }
        }
    }

    AudioInventory {
        sinks,
        sources,
        apps,
    }
}

fn list_audio_inventory_pactl() -> Result<AudioInventory, AudioError> {
    let sinks_short = run_pactl(&["list", "short", "sinks"])?;
    let sources_short = run_pactl(&["list", "short", "sources"])?;
    let sink_inputs = run_pactl(&["list", "sink-inputs"]).unwrap_or_default();
    let default_sink = run_pactl(&["get-default-sink"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let default_source = run_pactl(&["get-default-source"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();

    // Descriptions: best-effort from `pactl list sinks` / sources (optional).
    let sink_descs = parse_device_descriptions(&run_pactl(&["list", "sinks"]).unwrap_or_default());
    let source_descs =
        parse_device_descriptions(&run_pactl(&["list", "sources"]).unwrap_or_default());

    Ok(inventory_from_pactl_text(
        &sinks_short,
        &sources_short,
        &sink_inputs,
        &default_sink,
        &default_source,
        &sink_descs,
        &source_descs,
    ))
}

/// Parse Name + Description pairs from `pactl list sinks|sources`.
pub fn parse_device_descriptions(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut name: Option<String> = None;
    let mut desc: Option<String> = None;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("Sink #") || t.starts_with("Source #") {
            if let (Some(n), d) = (name.take(), desc.take()) {
                out.push((n, d.unwrap_or_default()));
            }
            continue;
        }
        if let Some(rest) = t.strip_prefix("Name:") {
            name = Some(rest.trim().to_string());
            continue;
        }
        if let Some(rest) = t.strip_prefix("Description:") {
            desc = Some(rest.trim().to_string());
        }
    }
    if let (Some(n), d) = (name, desc) {
        out.push((n, d.unwrap_or_default()));
    }
    out
}

// ---------------------------------------------------------------------------
// Setup / teardown
// ---------------------------------------------------------------------------

/// Classify how many independent sources we need (for mix vs direct).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureRecipe {
    None,
    /// Single existing source name (monitor or mic).
    Direct(String),
    /// Build a null-sink mix from these source names (+ optional moved apps).
    Mix {
        feed_sources: Vec<String>,
        /// Apps to move onto a capture sink (then hear-loopback → original speakers).
        apps: Vec<MovedApp>,
        /// Speakers/sink for the hear-loopback when apps were moved off the real sink.
        hear_sink: Option<String>,
    },
}

/// Pure planning step: turn intent + inventory into a recipe (no side effects).
pub fn plan_capture(
    plan: &AudioPlan,
    inv: &AudioInventory,
    default_sink: &str,
    default_source: &str,
) -> Result<CaptureRecipe, AudioError> {
    let plan = plan.clone().normalized();
    if !plan.enabled() {
        return Ok(CaptureRecipe::None);
    }

    let mut feeds: Vec<String> = Vec::new();
    let mut apps: Vec<MovedApp> = Vec::new();
    let mut hear_sink: Option<String> = None;

    match plan.system {
        SystemAudioMode::Off => {}
        SystemAudioMode::All => {
            let sink = plan
                .sink
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(default_sink);
            if sink.is_empty() {
                return Err(AudioError::Message(
                    "no default sink for system audio".into(),
                ));
            }
            // Prefer known sink from inventory when possible.
            let sink = inv
                .sinks
                .iter()
                .find(|s| s.name == sink)
                .map(|s| s.name.as_str())
                .unwrap_or(sink);
            feeds.push(sink_monitor_name(sink));
        }
        SystemAudioMode::App => {
            let want = plan
                .app
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| AudioError::Message("app audio selected but no app name".into()))?;
            let app = find_app(inv, want).ok_or_else(|| {
                AudioError::Message(format!(
                    "no playing app matching \"{want}\" (start playback and retry)"
                ))
            })?;
            let original = if app.sink.is_empty() {
                default_sink.to_string()
            } else {
                app.sink.clone()
            };
            apps.push(MovedApp {
                index: app.index,
                original_sink: original.clone(),
            });
            hear_sink = Some(original);
            // Capture comes from null.monitor after move — not a pre-existing feed.
        }
    }

    if plan.mic {
        let src = plan
            .mic_device
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                // Prefer default if it is not a monitor; else first non-monitor.
                if !default_source.is_empty() && !default_source.ends_with(".monitor") {
                    default_source.to_string()
                } else {
                    inv.mics()
                        .next()
                        .map(|s| s.name.clone())
                        .unwrap_or_default()
                }
            });
        if src.is_empty() {
            return Err(AudioError::Message("no microphone source found".into()));
        }
        feeds.push(src);
    }

    // Decide Direct vs Mix.
    let app_only = !apps.is_empty() && feeds.is_empty();
    let multi = feeds.len() > 1 || (!apps.is_empty() && !feeds.is_empty()) || app_only;

    if !multi {
        if let Some(one) = feeds.into_iter().next() {
            return Ok(CaptureRecipe::Direct(one));
        }
        return Ok(CaptureRecipe::None);
    }

    Ok(CaptureRecipe::Mix {
        feed_sources: feeds,
        apps,
        hear_sink,
    })
}

fn find_app<'a>(inv: &'a AudioInventory, want: &str) -> Option<&'a AudioAppInfo> {
    let want_l = want.to_ascii_lowercase();
    inv.apps
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(want))
        .or_else(|| {
            inv.apps.iter().find(|a| {
                a.name.to_ascii_lowercase().contains(&want_l)
                    || a.media_name
                        .as_ref()
                        .map(|m| m.to_ascii_lowercase().contains(&want_l))
                        .unwrap_or(false)
            })
        })
}

/// Execute a recipe against Pulse; returns session with capture source.
pub fn setup_session_with<P: PulseCtl>(
    plan: &AudioPlan,
    pulse: &mut P,
) -> Result<Option<AudioSession>, AudioError> {
    if !plan.enabled() {
        return Ok(None);
    }
    if !pulse.command_exists("pactl") {
        return Err(AudioError::PactlMissing);
    }

    // Leftover modules live in PipeWire after a crash; no live session here.
    let _ = scavenge_orphans_with(pulse, &[]);

    let inv = pulse.list_inventory()?;
    let default_sink = pulse.default_sink().unwrap_or_default();
    let default_source = pulse.default_source().unwrap_or_default();
    let recipe = plan_capture(plan, &inv, &default_sink, &default_source)?;

    match recipe {
        CaptureRecipe::None => Ok(None),
        CaptureRecipe::Direct(src) => Ok(Some(AudioSession {
            capture_source: src,
            module_ids: Vec::new(),
            moved_apps: Vec::new(),
        })),
        CaptureRecipe::Mix {
            feed_sources,
            apps,
            hear_sink,
        } => setup_mix(pulse, feed_sources, apps, hear_sink, &default_sink),
    }
}

fn rollback_mix<P: PulseCtl>(pulse: &mut P, module_ids: &[u32], moved: &[MovedApp]) {
    for m in moved.iter().rev() {
        let _ = pulse.move_sink_input(m.index, &m.original_sink);
    }
    for id in module_ids.iter().rev() {
        let _ = pulse.unload_module(*id);
    }
}

fn load_or_rollback<P: PulseCtl>(
    pulse: &mut P,
    module_ids: &mut Vec<u32>,
    moved: &[MovedApp],
    name: &str,
    args: &str,
) -> Result<(), AudioError> {
    match pulse.load_module(name, args) {
        Ok(id) => {
            module_ids.push(id);
            Ok(())
        }
        Err(e) => {
            rollback_mix(pulse, module_ids, moved);
            Err(e)
        }
    }
}

fn hear_sink_name(hear_sink: Option<&str>, default_sink: &str) -> Option<String> {
    let hear = hear_sink.filter(|s| !s.is_empty()).unwrap_or(default_sink);
    if hear.is_empty() {
        None
    } else {
        Some(hear.to_string())
    }
}

fn setup_mix<P: PulseCtl>(
    pulse: &mut P,
    feed_sources: Vec<String>,
    apps: Vec<MovedApp>,
    hear_sink: Option<String>,
    default_sink: &str,
) -> Result<Option<AudioSession>, AudioError> {
    let tag = std::process::id();
    // App + mic: apps on their own sink so the hear path cannot contain the mic.
    // A sink-input is not a source — we cannot filter the mic out of mix.monitor.
    if !apps.is_empty() && !feed_sources.is_empty() {
        return setup_app_plus_mic_mix(pulse, feed_sources, apps, hear_sink, default_sink, tag);
    }

    // Single null-sink:
    // - All + mic: loopback feeds into mix; do not move apps; no hear-loopback.
    // - App only: move apps onto mix; hear mix.monitor → speakers (mix has no mic).
    let sink_name = format!("hyprcap_mix_{tag}");
    let mut module_ids = Vec::new();
    load_or_rollback(
        pulse,
        &mut module_ids,
        &[],
        "module-null-sink",
        &format!("sink_name={sink_name} sink_properties=device.description=HyprcapMix"),
    )?;
    let mut moved = Vec::new();

    for app in &apps {
        if let Err(e) = pulse.move_sink_input(app.index, &sink_name) {
            rollback_mix(pulse, &module_ids, &moved);
            return Err(e);
        }
        moved.push(app.clone());
    }

    for src in &feed_sources {
        load_or_rollback(
            pulse,
            &mut module_ids,
            &moved,
            "module-loopback",
            &format!("source={src} sink={sink_name} latency_msec=20"),
        )?;
    }

    // Hear moved apps from the mix (safe only when the mix has no mic).
    if !apps.is_empty() {
        if let Some(hear) = hear_sink_name(hear_sink.as_deref(), default_sink) {
            load_or_rollback(
                pulse,
                &mut module_ids,
                &moved,
                "module-loopback",
                &format!("source={}.monitor sink={hear} latency_msec=20", sink_name),
            )?;
        }
    }

    Ok(Some(AudioSession {
        capture_source: sink_monitor_name(&sink_name),
        module_ids,
        moved_apps: moved,
    }))
}

/// App + mic graph:
///
/// `hyprcap_app_{pid}` — apps live here; hear `app.monitor` → speakers (no mic).
/// `hyprcap_mix_{pid}` — `app.monitor` + mic; `wf-recorder` captures `mix.monitor`.
fn setup_app_plus_mic_mix<P: PulseCtl>(
    pulse: &mut P,
    feed_sources: Vec<String>,
    apps: Vec<MovedApp>,
    hear_sink: Option<String>,
    default_sink: &str,
    tag: u32,
) -> Result<Option<AudioSession>, AudioError> {
    let app_sink = format!("hyprcap_app_{tag}");
    let mix_sink = format!("hyprcap_mix_{tag}");
    let mut module_ids = Vec::new();
    let mut moved = Vec::new();

    load_or_rollback(
        pulse,
        &mut module_ids,
        &moved,
        "module-null-sink",
        &format!("sink_name={app_sink} sink_properties=device.description=HyprcapApp"),
    )?;
    load_or_rollback(
        pulse,
        &mut module_ids,
        &moved,
        "module-null-sink",
        &format!("sink_name={mix_sink} sink_properties=device.description=HyprcapMix"),
    )?;

    for app in &apps {
        if let Err(e) = pulse.move_sink_input(app.index, &app_sink) {
            rollback_mix(pulse, &module_ids, &moved);
            return Err(e);
        }
        moved.push(app.clone());
    }

    if let Some(hear) = hear_sink_name(hear_sink.as_deref(), default_sink) {
        load_or_rollback(
            pulse,
            &mut module_ids,
            &moved,
            "module-loopback",
            &format!("source={}.monitor sink={hear} latency_msec=20", app_sink),
        )?;
    }

    load_or_rollback(
        pulse,
        &mut module_ids,
        &moved,
        "module-loopback",
        &format!(
            "source={}.monitor sink={mix_sink} latency_msec=20",
            app_sink
        ),
    )?;

    for src in &feed_sources {
        load_or_rollback(
            pulse,
            &mut module_ids,
            &moved,
            "module-loopback",
            &format!("source={src} sink={mix_sink} latency_msec=20"),
        )?;
    }

    Ok(Some(AudioSession {
        capture_source: sink_monitor_name(&mix_sink),
        module_ids,
        moved_apps: moved,
    }))
}

/// Tear down a session (best-effort). Returns warnings.
pub fn teardown_session_with<P: PulseCtl>(session: &AudioSession, pulse: &mut P) -> Vec<String> {
    let mut warnings = Vec::new();
    for m in session.moved_apps.iter().rev() {
        if let Err(e) = pulse.move_sink_input(m.index, &m.original_sink) {
            warnings.push(format!("restore app #{}: {e}", m.index));
        }
    }
    for id in session.module_ids.iter().rev() {
        if let Err(e) = pulse.unload_module(*id) {
            warnings.push(format!("unload module {id}: {e}"));
        }
    }
    warnings
}

/// Unload leftover Hyprcap Pulse modules (crash / kill without teardown).
///
/// Matches `module-null-sink` and `module-loopback` whose args mention
/// `hyprcap_mix_` or `hyprcap_app_`. Does not touch unrelated user loopbacks.
/// `keep_ids` are skipped (live session).
pub fn scavenge_orphans_with<P: PulseCtl>(pulse: &mut P, keep_ids: &[u32]) -> Vec<String> {
    let mut warnings = Vec::new();
    let mut modules = match pulse.list_modules() {
        Ok(m) => m,
        Err(e) => {
            warnings.push(format!("list modules: {e}"));
            return warnings;
        }
    };
    modules.retain(|m| !keep_ids.contains(&m.id) && is_hyprcap_module_args(&m.args));
    // Higher ids first: loopbacks are typically loaded after the sinks they reference.
    modules.sort_by_key(|m| std::cmp::Reverse(m.id));
    for m in modules {
        if let Err(e) = pulse.unload_module(m.id) {
            warnings.push(format!("unload orphan module {}: {e}", m.id));
        }
    }
    warnings
}

/// Production helpers.
pub fn list_audio_inventory() -> Result<AudioInventory, AudioError> {
    let mut p = PactlPulse;
    if !p.command_exists("pactl") {
        return Err(AudioError::PactlMissing);
    }
    p.list_inventory()
}

pub fn setup_session(plan: &AudioPlan) -> Result<Option<AudioSession>, AudioError> {
    let mut p = PactlPulse;
    setup_session_with(plan, &mut p)
}

pub fn teardown_session(session: &AudioSession) -> Vec<String> {
    let mut p = PactlPulse;
    teardown_session_with(session, &mut p)
}

pub fn scavenge_orphans(keep_ids: &[u32]) -> Vec<String> {
    let mut p = PactlPulse;
    if !p.command_exists("pactl") {
        return Vec::new();
    }
    scavenge_orphans_with(&mut p, keep_ids)
}

/// `wf-recorder` argv audio flag: `-aDEVICE` (no space) or omit.
pub fn audio_argv_flag(device: Option<&str>) -> Option<String> {
    device
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("-a{s}"))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn sink_monitor_suffix() {
        assert_eq!(
            sink_monitor_name("alsa_output.usb.analog-stereo"),
            "alsa_output.usb.analog-stereo.monitor"
        );
    }

    #[test]
    fn parse_short_sinks_basic() {
        let t = "54\talsa_output.pci.hdmi-stereo\tPipeWire\ts32le 2ch 48000Hz\tSUSPENDED\n";
        let v = parse_short_sinks(t);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].1, "alsa_output.pci.hdmi-stereo");
    }

    #[test]
    fn parse_sink_inputs_spotify() {
        let t = r#"
Sink Input #2862
        Sink: 2585
        Properties:
                media.name = "Spotify"
                application.name = "Spotify"
"#;
        let apps = parse_sink_inputs(t);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].index, 2862);
        assert_eq!(apps[0].name, "Spotify");
    }

    #[test]
    fn plan_all_direct() {
        let plan = AudioPlan::system_all();
        let inv = AudioInventory {
            sinks: vec![AudioSinkInfo {
                name: "spk".into(),
                description: "Speakers".into(),
                is_default: true,
            }],
            ..Default::default()
        };
        let r = plan_capture(&plan, &inv, "spk", "mic").unwrap();
        assert_eq!(r, CaptureRecipe::Direct("spk.monitor".into()));
    }

    #[test]
    fn plan_mic_only_direct() {
        let plan = AudioPlan {
            mic: true,
            mic_device: Some("mic1".into()),
            ..Default::default()
        };
        let inv = AudioInventory::default();
        let r = plan_capture(&plan, &inv, "spk", "mic1").unwrap();
        assert_eq!(r, CaptureRecipe::Direct("mic1".into()));
    }

    #[test]
    fn plan_all_plus_mic_mix() {
        let plan = AudioPlan {
            system: SystemAudioMode::All,
            mic: true,
            mic_device: Some("mic1".into()),
            ..Default::default()
        };
        let inv = AudioInventory {
            sinks: vec![AudioSinkInfo {
                name: "spk".into(),
                description: "S".into(),
                is_default: true,
            }],
            ..Default::default()
        };
        match plan_capture(&plan, &inv, "spk", "mic1").unwrap() {
            CaptureRecipe::Mix {
                feed_sources, apps, ..
            } => {
                assert_eq!(
                    feed_sources,
                    vec!["spk.monitor".to_string(), "mic1".to_string()]
                );
                assert!(apps.is_empty());
            }
            other => panic!("expected mix, got {other:?}"),
        }
    }

    #[test]
    fn plan_app_mix() {
        let plan = AudioPlan {
            system: SystemAudioMode::App,
            app: Some("Spotify".into()),
            ..Default::default()
        };
        let inv = AudioInventory {
            apps: vec![AudioAppInfo {
                index: 9,
                name: "Spotify".into(),
                media_name: None,
                sink: "spk".into(),
            }],
            ..Default::default()
        };
        match plan_capture(&plan, &inv, "spk", "mic").unwrap() {
            CaptureRecipe::Mix {
                feed_sources,
                apps,
                hear_sink,
            } => {
                assert!(feed_sources.is_empty());
                assert_eq!(apps.len(), 1);
                assert_eq!(apps[0].index, 9);
                assert_eq!(hear_sink.as_deref(), Some("spk"));
            }
            other => panic!("expected mix, got {other:?}"),
        }
    }

    #[test]
    fn audio_argv_flag_format() {
        assert_eq!(
            audio_argv_flag(Some("spk.monitor")).as_deref(),
            Some("-aspk.monitor")
        );
        assert_eq!(audio_argv_flag(Some("")), None);
        assert_eq!(audio_argv_flag(None), None);
    }

    #[test]
    fn resolve_legacy_and_plan() {
        let cfg = crate::config::Config {
            audio_default: false,
            ..crate::config::Config::default()
        };
        assert!(!AudioPlan::resolve(None, None, &cfg).enabled());
        assert_eq!(
            AudioPlan::resolve(None, Some(true), &cfg).system,
            SystemAudioMode::All
        );
        let p = AudioPlan {
            system: SystemAudioMode::Off,
            mic: true,
            ..Default::default()
        };
        assert!(AudioPlan::resolve(Some(p), Some(true), &cfg).mic);
    }

    #[derive(Default)]
    struct FakePulse {
        default_sink: String,
        default_source: String,
        inv: AudioInventory,
        modules: HashMap<u32, String>,
        next_id: u32,
        moves: Vec<(u32, String)>,
        fail_load: bool,
        /// 1-based load_module call that should fail (rollback tests).
        fail_on_load: Option<u32>,
        load_calls: u32,
    }

    impl FakePulse {
        fn preload(&mut self, id: u32, name: &str, args: &str) {
            self.modules.insert(id, format!("{name} {args}"));
        }

        fn module_recs(&self) -> Vec<&str> {
            self.modules.values().map(String::as_str).collect()
        }
    }

    impl PulseCtl for FakePulse {
        fn command_exists(&self, binary: &str) -> bool {
            binary == "pactl"
        }
        fn default_sink(&mut self) -> Result<String, AudioError> {
            Ok(self.default_sink.clone())
        }
        fn default_source(&mut self) -> Result<String, AudioError> {
            Ok(self.default_source.clone())
        }
        fn list_inventory(&mut self) -> Result<AudioInventory, AudioError> {
            Ok(self.inv.clone())
        }
        fn list_modules(&mut self) -> Result<Vec<PulseModule>, AudioError> {
            let mut out: Vec<PulseModule> = self
                .modules
                .iter()
                .map(|(id, rec)| {
                    let (name, args) = rec.split_once(' ').unwrap_or((rec.as_str(), ""));
                    PulseModule {
                        id: *id,
                        name: name.to_string(),
                        args: args.to_string(),
                    }
                })
                .collect();
            out.sort_by_key(|m| m.id);
            Ok(out)
        }
        fn load_module(&mut self, name: &str, args: &str) -> Result<u32, AudioError> {
            self.load_calls += 1;
            if self.fail_load || self.fail_on_load == Some(self.load_calls) {
                return Err(AudioError::Message("fail".into()));
            }
            let id = self.next_id;
            self.next_id += 1;
            self.modules.insert(id, format!("{name} {args}"));
            Ok(id)
        }
        fn unload_module(&mut self, id: u32) -> Result<(), AudioError> {
            self.modules.remove(&id);
            Ok(())
        }
        fn move_sink_input(&mut self, index: u32, sink: &str) -> Result<(), AudioError> {
            self.moves.push((index, sink.to_string()));
            Ok(())
        }
    }

    fn spotify_on_spk() -> AudioInventory {
        AudioInventory {
            apps: vec![AudioAppInfo {
                index: 42,
                name: "Spotify".into(),
                media_name: None,
                sink: "spk".into(),
            }],
            sinks: vec![AudioSinkInfo {
                name: "spk".into(),
                description: "S".into(),
                is_default: true,
            }],
            sources: vec![AudioSourceInfo {
                name: "mic".into(),
                description: "M".into(),
                is_default: true,
                is_monitor: false,
            }],
            ..Default::default()
        }
    }

    fn app_plus_mic_plan() -> AudioPlan {
        AudioPlan {
            system: SystemAudioMode::App,
            app: Some("Spotify".into()),
            mic: true,
            mic_device: Some("mic".into()),
            ..Default::default()
        }
    }

    fn app_only_plan() -> AudioPlan {
        AudioPlan {
            system: SystemAudioMode::App,
            app: Some("Spotify".into()),
            ..Default::default()
        }
    }

    #[test]
    fn setup_direct_no_modules() {
        let mut pulse = FakePulse {
            default_sink: "spk".into(),
            default_source: "mic".into(),
            inv: AudioInventory {
                sinks: vec![AudioSinkInfo {
                    name: "spk".into(),
                    description: "S".into(),
                    is_default: true,
                }],
                ..Default::default()
            },
            next_id: 1,
            ..Default::default()
        };
        let sess = setup_session_with(&AudioPlan::system_all(), &mut pulse)
            .unwrap()
            .unwrap();
        assert_eq!(sess.capture_source, "spk.monitor");
        assert!(sess.module_ids.is_empty());
    }

    #[test]
    fn setup_mix_loads_null_and_loopbacks() {
        let mut pulse = FakePulse {
            default_sink: "spk".into(),
            default_source: "mic".into(),
            inv: AudioInventory {
                sinks: vec![AudioSinkInfo {
                    name: "spk".into(),
                    description: "S".into(),
                    is_default: true,
                }],
                sources: vec![AudioSourceInfo {
                    name: "mic".into(),
                    description: "M".into(),
                    is_default: true,
                    is_monitor: false,
                }],
                ..Default::default()
            },
            next_id: 10,
            ..Default::default()
        };
        let plan = AudioPlan {
            system: SystemAudioMode::All,
            mic: true,
            ..Default::default()
        };
        let sess = setup_session_with(&plan, &mut pulse).unwrap().unwrap();
        assert!(sess.capture_source.ends_with(".monitor"));
        assert!(sess.module_ids.len() >= 3); // null + 2 loopbacks
        teardown_session_with(&sess, &mut pulse);
        assert!(pulse.modules.is_empty());
    }

    #[test]
    fn setup_app_moves_and_restores() {
        let mut pulse = FakePulse {
            default_sink: "spk".into(),
            default_source: "mic".into(),
            inv: AudioInventory {
                apps: vec![AudioAppInfo {
                    index: 42,
                    name: "Spotify".into(),
                    media_name: None,
                    sink: "spk".into(),
                }],
                sinks: vec![AudioSinkInfo {
                    name: "spk".into(),
                    description: "S".into(),
                    is_default: true,
                }],
                ..Default::default()
            },
            next_id: 5,
            ..Default::default()
        };
        let plan = AudioPlan {
            system: SystemAudioMode::App,
            app: Some("Spotify".into()),
            ..Default::default()
        };
        let sess = setup_session_with(&plan, &mut pulse).unwrap().unwrap();
        assert!(!sess.moved_apps.is_empty());
        assert!(pulse
            .moves
            .iter()
            .any(|(i, s)| *i == 42 && s.starts_with("hyprcap_mix_")));
        teardown_session_with(&sess, &mut pulse);
        assert!(pulse.moves.iter().any(|(i, s)| *i == 42 && s == "spk"));
    }

    #[test]
    fn parse_short_modules_incident_format() {
        let t = "\
536870916\tmodule-null-sink\tsink_name=hyprcap_mix_177289
536870917\tmodule-loopback\tsource=USB_MIC sink=hyprcap_mix_177289
536870918\tmodule-loopback\tsource=hyprcap_mix_177289.monitor sink=USB_HEADPHONES
24\tmodule-always-sink
";
        let mods = parse_short_modules(t);
        assert_eq!(mods.len(), 4);
        assert_eq!(mods[0].id, 536870916);
        assert_eq!(mods[0].name, "module-null-sink");
        assert!(is_hyprcap_module_args(&mods[0].args));
        assert!(is_hyprcap_module_args(&mods[2].args));
        assert!(!is_hyprcap_module_args(&mods[3].args));
    }

    /// App + mic: hear apps only — never mix.monitor (that would be sidetone).
    #[test]
    fn setup_app_plus_mic_no_sidetone() {
        let mut pulse = FakePulse {
            default_sink: "spk".into(),
            default_source: "mic".into(),
            inv: spotify_on_spk(),
            next_id: 10,
            ..Default::default()
        };
        let sess = setup_session_with(&app_plus_mic_plan(), &mut pulse)
            .unwrap()
            .unwrap();

        assert!(
            sess.capture_source.starts_with("hyprcap_mix_")
                && sess.capture_source.ends_with(".monitor"),
            "capture_source={}",
            sess.capture_source
        );

        let recs = pulse.module_recs();
        let nulls: Vec<_> = recs
            .iter()
            .filter(|s| s.starts_with("module-null-sink"))
            .copied()
            .collect();
        assert_eq!(nulls.len(), 2, "{recs:?}");
        assert!(nulls.iter().any(|s| s.contains("hyprcap_app_")));
        assert!(nulls.iter().any(|s| s.contains("hyprcap_mix_")));

        let hears: Vec<_> = recs
            .iter()
            .filter(|s| s.starts_with("module-loopback") && s.contains("sink=spk"))
            .copied()
            .collect();
        assert_eq!(hears.len(), 1, "hear path: {recs:?}");
        assert!(
            hears[0].contains("source=hyprcap_app_") && hears[0].contains(".monitor"),
            "{}",
            hears[0]
        );
        assert!(
            !hears[0].contains("hyprcap_mix_"),
            "hear must not be mix.monitor: {}",
            hears[0]
        );

        assert!(
            recs.iter().any(|s| {
                s.starts_with("module-loopback")
                    && s.contains("source=mic")
                    && s.contains("sink=hyprcap_mix_")
            }),
            "mic → mix: {recs:?}"
        );
        assert!(
            !recs.iter().any(|s| {
                s.starts_with("module-loopback")
                    && s.contains("source=mic")
                    && s.contains("sink=spk")
            }),
            "mic must not go to speakers: {recs:?}"
        );
        assert!(
            !recs.iter().any(|s| s.contains("source=hyprcap_mix_")
                && s.contains(".monitor")
                && s.contains("sink=spk")),
            "no mix.monitor hear: {recs:?}"
        );

        assert!(pulse
            .moves
            .iter()
            .any(|(i, s)| *i == 42 && s.starts_with("hyprcap_app_")));
        assert!(!pulse
            .moves
            .iter()
            .any(|(i, s)| *i == 42 && s.starts_with("hyprcap_mix_")));
    }

    /// App-only: one null-sink, move onto mix, hear mix.monitor, no app sink.
    #[test]
    fn setup_app_only_single_sink() {
        let mut pulse = FakePulse {
            default_sink: "spk".into(),
            default_source: "mic".into(),
            inv: spotify_on_spk(),
            next_id: 5,
            ..Default::default()
        };
        let sess = setup_session_with(&app_only_plan(), &mut pulse)
            .unwrap()
            .unwrap();
        assert!(sess.capture_source.starts_with("hyprcap_mix_"));

        let recs = pulse.module_recs();
        let nulls: Vec<_> = recs
            .iter()
            .filter(|s| s.starts_with("module-null-sink"))
            .copied()
            .collect();
        assert_eq!(nulls.len(), 1, "{recs:?}");
        assert!(nulls[0].contains("hyprcap_mix_"));
        assert!(!recs.iter().any(|s| s.contains("hyprcap_app_")));

        assert!(pulse
            .moves
            .iter()
            .any(|(i, s)| *i == 42 && s.starts_with("hyprcap_mix_")));

        assert!(recs.iter().any(|s| {
            s.starts_with("module-loopback")
                && s.contains("source=hyprcap_mix_")
                && s.contains(".monitor")
                && s.contains("sink=spk")
        }));
    }

    /// All + mic: mix of sink.monitor + mic, no app moves, no hear-loopback.
    #[test]
    fn setup_all_plus_mic_no_hear() {
        let mut pulse = FakePulse {
            default_sink: "spk".into(),
            default_source: "mic".into(),
            inv: AudioInventory {
                sinks: vec![AudioSinkInfo {
                    name: "spk".into(),
                    description: "S".into(),
                    is_default: true,
                }],
                sources: vec![AudioSourceInfo {
                    name: "mic".into(),
                    description: "M".into(),
                    is_default: true,
                    is_monitor: false,
                }],
                ..Default::default()
            },
            next_id: 10,
            ..Default::default()
        };
        let plan = AudioPlan {
            system: SystemAudioMode::All,
            mic: true,
            ..Default::default()
        };
        let sess = setup_session_with(&plan, &mut pulse).unwrap().unwrap();
        assert!(sess.moved_apps.is_empty());
        assert!(pulse.moves.is_empty());

        let recs = pulse.module_recs();
        assert_eq!(
            recs.iter()
                .filter(|s| s.starts_with("module-null-sink"))
                .count(),
            1
        );
        assert!(!recs.iter().any(|s| s.contains("hyprcap_app_")));
        assert!(recs
            .iter()
            .any(|s| s.contains("source=spk.monitor") && s.contains("sink=hyprcap_mix_")));
        assert!(recs
            .iter()
            .any(|s| s.contains("source=mic") && s.contains("sink=hyprcap_mix_")));
        assert!(
            !recs
                .iter()
                .any(|s| { s.starts_with("module-loopback") && s.contains("sink=spk") }),
            "All+mic must not hear-loopback to speakers: {recs:?}"
        );
    }

    #[test]
    fn teardown_app_plus_mic_empties_modules() {
        let mut pulse = FakePulse {
            default_sink: "spk".into(),
            default_source: "mic".into(),
            inv: spotify_on_spk(),
            next_id: 10,
            ..Default::default()
        };
        let sess = setup_session_with(&app_plus_mic_plan(), &mut pulse)
            .unwrap()
            .unwrap();
        assert!(!pulse.modules.is_empty());
        teardown_session_with(&sess, &mut pulse);
        assert!(pulse.modules.is_empty(), "{:?}", pulse.modules);
        assert_eq!(
            pulse
                .moves
                .iter()
                .rev()
                .find(|(i, _)| *i == 42)
                .map(|(_, s)| s.as_str()),
            Some("spk")
        );
    }

    #[test]
    fn scavenge_orphans_unloads_hyprcap_keeps_foreign() {
        let mut pulse = FakePulse {
            default_sink: "spk".into(),
            default_source: "mic".into(),
            inv: AudioInventory {
                sinks: vec![AudioSinkInfo {
                    name: "spk".into(),
                    description: "S".into(),
                    is_default: true,
                }],
                ..Default::default()
            },
            next_id: 100,
            ..Default::default()
        };
        pulse.preload(
            1,
            "module-null-sink",
            "sink_name=hyprcap_mix_999 sink_properties=device.description=HyprcapMix",
        );
        pulse.preload(
            2,
            "module-loopback",
            "source=USB_MIC sink=hyprcap_mix_999 latency_msec=20",
        );
        pulse.preload(
            3,
            "module-loopback",
            "source=hyprcap_mix_999.monitor sink=USB_HEADPHONES latency_msec=20",
        );
        pulse.preload(
            4,
            "module-loopback",
            "source=other_mic sink=spk latency_msec=20",
        );

        let warnings = scavenge_orphans_with(&mut pulse, &[]);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(pulse.modules.len(), 1);
        assert!(pulse.modules.contains_key(&4));
        assert!(!pulse.module_recs().iter().any(|s| s.contains("hyprcap_")));

        // Live session ids are not scavenged.
        pulse.preload(5, "module-null-sink", "sink_name=hyprcap_mix_live");
        let warnings = scavenge_orphans_with(&mut pulse, &[5]);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(pulse.modules.contains_key(&5));
        pulse.modules.remove(&5);

        // setup_session in Idle also scavenges leftovers before building.
        pulse.preload(1, "module-null-sink", "sink_name=hyprcap_mix_999");
        pulse.preload(2, "module-loopback", "source=mic sink=hyprcap_mix_999");
        pulse.preload(
            3,
            "module-loopback",
            "source=hyprcap_mix_999.monitor sink=spk",
        );
        let sess = setup_session_with(&AudioPlan::system_all(), &mut pulse)
            .unwrap()
            .unwrap();
        assert_eq!(sess.capture_source, "spk.monitor");
        assert!(sess.module_ids.is_empty());
        assert_eq!(pulse.modules.len(), 1);
        assert!(pulse.modules.contains_key(&4));
    }

    #[test]
    fn setup_mix_rollback_on_second_load() {
        let mut pulse = FakePulse {
            default_sink: "spk".into(),
            default_source: "mic".into(),
            inv: spotify_on_spk(),
            next_id: 10,
            fail_on_load: Some(2),
            ..Default::default()
        };
        let err = setup_session_with(&app_plus_mic_plan(), &mut pulse).unwrap_err();
        assert!(err.to_string().contains("fail"), "{err}");
        assert!(
            pulse.modules.is_empty(),
            "rollback must unload the extra app sink: {:?}",
            pulse.modules
        );
        assert!(
            !pulse.moves.iter().any(|(_, s)| s.contains("hyprcap_")),
            "no apps left on a hyprcap sink: {:?}",
            pulse.moves
        );
    }
}
