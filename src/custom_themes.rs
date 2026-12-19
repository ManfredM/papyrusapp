//! User-generated AI color schemes and workspace background images
//! (REQ-PAP-472 / SYS-PAP-269 / DET-PAP-496, issue #2381).

use std::fs;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::Arc;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures::StreamExt;
use serde::{Deserialize, Serialize};

use crate::doc_images::{sniff, Sniffed};
use crate::identities::atomic_write_owner_only;
use crate::illustrations::{
    IllustrationBackend, IllustrationError, IllustrationRequest, IllustrationResult,
};
use crate::llm::{ChatRequest, LlmClient};

pub const MAX_CUSTOM_THEMES: usize = 50;
pub const MAX_NAME_CHARS: usize = 80;
pub const MAX_DESCRIPTION_CHARS: usize = 240;
pub const MAX_PROMPT_CHARS: usize = 2000;
pub const MAX_BACKGROUND_BYTES: usize = 10 * 1024 * 1024;
const STAGING_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const INDEX_FILE: &str = "themes.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CustomThemeError {
    InvalidInput(String),
    NotFound(String),
    LimitReached(String),
    GenerationFailed(String),
    Storage(String),
}

impl std::fmt::Display for CustomThemeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInput(msg)
            | Self::NotFound(msg)
            | Self::LimitReached(msg)
            | Self::GenerationFailed(msg)
            | Self::Storage(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for CustomThemeError {}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundSource {
    AiGemini,
    AiLocal,
    Upload,
}

impl BackgroundSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AiGemini => "ai_gemini",
            Self::AiLocal => "ai_local",
            Self::Upload => "upload",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackgroundMeta {
    pub filename: String,
    pub media_type: String,
    pub byte_len: usize,
    pub source: BackgroundSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ThemeTokens {
    pub workspace: String,
    pub panel: String,
    pub raised: String,
    pub recessed: String,
    pub chrome_shade: String,
    pub note: String,
    pub ink: String,
    pub secondary: String,
    pub muted: String,
    pub accent: String,
    pub accent_hover: String,
    pub on_accent: String,
    pub accent_soft: String,
    pub focus: String,
    pub line: String,
    pub line_2: String,
    pub rule: String,
    pub info: String,
    pub on_info: String,
    pub info_soft: String,
    pub live: String,
    pub on_live: String,
    pub live_soft: String,
    pub caution: String,
    pub on_caution: String,
    pub caution_soft: String,
    pub success: String,
    pub on_success: String,
    pub success_soft: String,
    pub badge_primary_fill: String,
    pub badge_primary_content: String,
    pub badge_neutral_fill: String,
    pub badge_neutral_content: String,
    pub badge_info_fill: String,
    pub badge_info_content: String,
    pub badge_live_fill: String,
    pub badge_live_content: String,
    pub badge_caution_fill: String,
    pub badge_caution_content: String,
    pub badge_success_fill: String,
    pub badge_success_content: String,
    pub glass: String,
    pub glass_edge: String,
    pub scrim: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CustomTheme {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub background_prompt: String,
    pub light: ThemeTokens,
    pub dark: ThemeTokens,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<BackgroundMeta>,
    pub created_at: u64,
    pub updated_at: u64,
}

pub const INDEX_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ContrastIssue {
    pub mode: String,
    pub pair: String,
    pub ratio: f64,
    pub required: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CustomThemesSnapshot {
    pub schema_version: u32,
    pub active_theme_id: Option<String>,
    pub themes: Vec<CustomTheme>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_background: Option<BackgroundMeta>,
    #[serde(default)]
    pub workspace_background_prompt: String,
}

impl Default for CustomThemesSnapshot {
    fn default() -> Self {
        Self {
            schema_version: INDEX_SCHEMA_VERSION,
            active_theme_id: None,
            themes: Vec::new(),
            workspace_background: None,
            workspace_background_prompt: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct PaletteSeed {
    pub workspace: String,
    pub panel: String,
    #[serde(default)]
    pub raised: Option<String>,
    #[serde(default)]
    pub recessed: Option<String>,
    pub ink: String,
    #[serde(default)]
    pub secondary: Option<String>,
    #[serde(default)]
    pub muted: Option<String>,
    pub accent: String,
    #[serde(default)]
    pub on_accent: Option<String>,
    #[serde(default)]
    pub line: Option<String>,
    #[serde(default)]
    pub info: Option<String>,
    #[serde(default)]
    pub live: Option<String>,
    #[serde(default)]
    pub caution: Option<String>,
    #[serde(default)]
    pub success: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CustomThemeDraft {
    pub name: String,
    pub description: String,
    pub prompt: String,
    pub background_prompt: String,
    pub light: ThemeTokens,
    pub dark: ThemeTokens,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StagedBackground {
    pub token: String,
    pub media_type: String,
    pub byte_len: usize,
    pub source: BackgroundSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StagedBackgroundRecord {
    filename: String,
    media_type: String,
    byte_len: usize,
    source: BackgroundSource,
    #[serde(default)]
    model_id: Option<String>,
    created_at: u64,
}

#[derive(Debug, Clone)]
pub struct CreateThemeInput {
    pub name: String,
    pub description: String,
    pub prompt: String,
    pub background_prompt: String,
    pub light: ThemeTokens,
    pub dark: ThemeTokens,
    pub background_token: Option<String>,
    pub activate: bool,
    pub preserve_manual_colors: bool,
}

#[derive(Debug, Clone)]
pub struct UpdateThemeInput {
    pub name: Option<String>,
    pub description: Option<String>,
    pub prompt: Option<String>,
    pub background_prompt: Option<String>,
    pub light: Option<ThemeTokens>,
    pub dark: Option<ThemeTokens>,
    pub background_token: Option<String>,
    pub remove_background: bool,
    pub preserve_manual_colors: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rgb {
    r: u8,
    g: u8,
    b: u8,
}

impl Rgb {
    fn from_hex(raw: &str) -> Result<Self, CustomThemeError> {
        let s = raw.trim();
        let hex = s.strip_prefix('#').unwrap_or(s);
        if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            let r = u8::from_str_radix(&hex[0..2], 16)
                .map_err(|_| CustomThemeError::InvalidInput(format!("Invalid hex color: {raw}")))?;
            let g = u8::from_str_radix(&hex[2..4], 16)
                .map_err(|_| CustomThemeError::InvalidInput(format!("Invalid hex color: {raw}")))?;
            let b = u8::from_str_radix(&hex[4..6], 16)
                .map_err(|_| CustomThemeError::InvalidInput(format!("Invalid hex color: {raw}")))?;
            Ok(Self { r, g, b })
        } else if hex.len() == 3 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            let expand = |slice: &str| -> Result<u8, CustomThemeError> {
                let n = u8::from_str_radix(slice, 16).map_err(|_| {
                    CustomThemeError::InvalidInput(format!("Invalid hex color: {raw}"))
                })?;
                Ok(n * 17)
            };
            Ok(Self {
                r: expand(&hex[0..1])?,
                g: expand(&hex[1..2])?,
                b: expand(&hex[2..3])?,
            })
        } else {
            Err(CustomThemeError::InvalidInput(format!(
                "Color must be a 6-digit hex value like #1a2b3c (got '{raw}')"
            )))
        }
    }

    fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    fn to_rgba(self, alpha: f64) -> String {
        format!("rgba({}, {}, {}, {:.2})", self.r, self.g, self.b, alpha)
    }

    fn relative_luminance(self) -> f64 {
        let lin = |c: u8| {
            let v = f64::from(c) / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(self.r) + 0.7152 * lin(self.g) + 0.0722 * lin(self.b)
    }

    fn contrast(self, other: Self) -> f64 {
        let l1 = self.relative_luminance();
        let l2 = other.relative_luminance();
        let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
        (hi + 0.05) / (lo + 0.05)
    }

    fn mix(self, target: Self, target_weight: f64) -> Self {
        let t = target_weight.clamp(0.0, 1.0);
        let s = 1.0 - t;
        Self {
            r: (f64::from(self.r) * s + f64::from(target.r) * t).round() as u8,
            g: (f64::from(self.g) * s + f64::from(target.g) * t).round() as u8,
            b: (f64::from(self.b) * s + f64::from(target.b) * t).round() as u8,
        }
    }
}

const WHITE: Rgb = Rgb {
    r: 255,
    g: 255,
    b: 255,
};
const BLACK: Rgb = Rgb { r: 8, g: 10, b: 14 };

fn clamp_surface_luminance(color: Rgb, dark: bool, min_lum: f64, max_lum: f64) -> Rgb {
    let lum = color.relative_luminance();
    if lum >= min_lum && lum <= max_lum {
        return color;
    }
    let target_dark = if dark {
        Rgb {
            r: 14,
            g: 18,
            b: 26,
        }
    } else {
        WHITE
    };
    if lum < min_lum {
        // Lighten toward white until >= min_lum
        let mut lo = 0.0_f64;
        let mut hi = 1.0_f64;
        for _ in 0..24 {
            let mid = (lo + hi) * 0.5;
            if color.mix(WHITE, mid).relative_luminance() >= min_lum {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        color.mix(WHITE, hi)
    } else {
        // Darken toward deep neutral until <= max_lum
        let mut lo = 0.0_f64;
        let mut hi = 1.0_f64;
        for _ in 0..24 {
            let mid = (lo + hi) * 0.5;
            if color.mix(target_dark, mid).relative_luminance() <= max_lum {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        color.mix(target_dark, hi)
    }
}

fn ensure_contrast_against(
    color: Rgb,
    backgrounds: &[Rgb],
    min_ratio: f64,
    prefer_light: bool,
) -> Rgb {
    if backgrounds
        .iter()
        .all(|bg| color.contrast(*bg) >= min_ratio)
    {
        return color;
    }
    let try_direction = |target: Rgb| -> Option<Rgb> {
        if backgrounds
            .iter()
            .all(|bg| target.contrast(*bg) >= min_ratio)
        {
            let mut lo = 0.0_f64;
            let mut hi = 1.0_f64;
            for _ in 0..28 {
                let mid = (lo + hi) * 0.5;
                let candidate = color.mix(target, mid);
                if backgrounds
                    .iter()
                    .all(|bg| candidate.contrast(*bg) >= min_ratio)
                {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            Some(color.mix(target, hi))
        } else {
            None
        }
    };
    let (first, second) = if prefer_light {
        (WHITE, Rgb { r: 0, g: 0, b: 0 })
    } else {
        (Rgb { r: 0, g: 0, b: 0 }, WHITE)
    };
    try_direction(first)
        .or_else(|| try_direction(second))
        .unwrap_or_else(|| {
            let avg_lum = backgrounds
                .iter()
                .map(|bg| bg.relative_luminance())
                .sum::<f64>()
                / (backgrounds.len().max(1) as f64);
            if avg_lum < 0.25 {
                WHITE
            } else {
                Rgb { r: 0, g: 0, b: 0 }
            }
        })
}

fn best_on_color(preferred: Option<Rgb>, fill: Rgb, min_ratio: f64) -> Rgb {
    if let Some(pref) = preferred {
        if pref.contrast(fill) >= min_ratio {
            return pref;
        }
    }
    let light_candidate = WHITE;
    let dark_candidate = Rgb {
        r: 12,
        g: 16,
        b: 22,
    };
    if light_candidate.contrast(fill) >= dark_candidate.contrast(fill) {
        if light_candidate.contrast(fill) >= min_ratio {
            light_candidate
        } else {
            ensure_contrast_against(light_candidate, &[fill], min_ratio, true)
        }
    } else if dark_candidate.contrast(fill) >= min_ratio {
        dark_candidate
    } else {
        ensure_contrast_against(dark_candidate, &[fill], min_ratio, false)
    }
}

fn repair_accent_for_on_color(accent: Rgb, dark: bool) -> (Rgb, Rgb) {
    // Ensure accent itself can host either white or dark ink cleanly (>= 4.6:1)
    let on_white = accent.contrast(WHITE);
    let on_dark = accent.contrast(Rgb {
        r: 12,
        g: 16,
        b: 22,
    });
    if on_white.max(on_dark) >= 4.6 {
        let on_accent = best_on_color(None, accent, 4.6);
        return (accent, on_accent);
    }
    let adjusted = if dark {
        ensure_contrast_against(
            accent,
            &[Rgb {
                r: 12,
                g: 16,
                b: 22,
            }],
            4.8,
            true,
        )
    } else {
        ensure_contrast_against(accent, &[WHITE], 4.8, false)
    };
    let on_accent = best_on_color(None, adjusted, 4.6);
    (adjusted, on_accent)
}

/// Deterministically normalize a light or dark seed palette into a complete
/// `ThemeTokens` set that satisfies every WCAG 2.1 contrast invariant.
pub fn normalize_and_repair_palette(
    seed: &PaletteSeed,
    dark: bool,
) -> Result<ThemeTokens, CustomThemeError> {
    let raw_workspace = Rgb::from_hex(&seed.workspace)?;
    let raw_panel = Rgb::from_hex(&seed.panel)?;
    let raw_raised = seed.raised.as_deref().map(Rgb::from_hex).transpose()?;
    let raw_recessed = seed.recessed.as_deref().map(Rgb::from_hex).transpose()?;
    let raw_ink = Rgb::from_hex(&seed.ink)?;
    let raw_secondary = seed.secondary.as_deref().map(Rgb::from_hex).transpose()?;
    let raw_muted = seed.muted.as_deref().map(Rgb::from_hex).transpose()?;
    let raw_accent = Rgb::from_hex(&seed.accent)?;
    let raw_on_accent = seed.on_accent.as_deref().map(Rgb::from_hex).transpose()?;
    let raw_line = seed.line.as_deref().map(Rgb::from_hex).transpose()?;

    let (workspace, panel, raised, recessed) = if dark {
        let ws = clamp_surface_luminance(raw_workspace, true, 0.008, 0.08);
        let pn = clamp_surface_luminance(raw_panel, true, 0.02, 0.14);
        let rs = clamp_surface_luminance(
            raw_raised.unwrap_or_else(|| pn.mix(WHITE, 0.08)),
            true,
            0.03,
            0.20,
        );
        let rc = clamp_surface_luminance(
            raw_recessed.unwrap_or_else(|| ws.mix(BLACK, 0.15)),
            true,
            0.006,
            0.10,
        );
        (ws, pn, rs, rc)
    } else {
        let ws = clamp_surface_luminance(raw_workspace, false, 0.65, 0.94);
        let pn = clamp_surface_luminance(raw_panel, false, 0.78, 1.0);
        let rs = clamp_surface_luminance(
            raw_raised.unwrap_or_else(|| pn.mix(ws, 0.45)),
            false,
            0.60,
            0.98,
        );
        let rc = clamp_surface_luminance(
            raw_recessed.unwrap_or_else(|| ws.mix(raw_accent, 0.07)),
            false,
            0.55,
            0.90,
        );
        (ws, pn, rs, rc)
    };

    let text_surfaces = [workspace, panel, recessed];
    let prefer_light_ink = dark;
    let ink = ensure_contrast_against(raw_ink, &text_surfaces, 7.0, prefer_light_ink);
    let secondary = ensure_contrast_against(
        raw_secondary.unwrap_or_else(|| ink.mix(panel, 0.28)),
        &text_surfaces,
        5.0,
        prefer_light_ink,
    );
    let muted = ensure_contrast_against(
        raw_muted.unwrap_or_else(|| ink.mix(panel, 0.45)),
        &text_surfaces,
        4.65,
        prefer_light_ink,
    );

    let (accent, default_on_accent) = repair_accent_for_on_color(raw_accent, dark);
    let on_accent = match raw_on_accent {
        Some(pref) if pref.contrast(accent) >= 4.6 => pref,
        _ => default_on_accent,
    };
    let accent_hover = if dark {
        accent.mix(WHITE, 0.16)
    } else {
        accent.mix(BLACK, 0.18)
    };
    let accent_soft = if dark {
        accent.mix(workspace, 0.72)
    } else {
        accent.mix(panel, 0.84)
    };
    let focus = ensure_contrast_against(accent, &[workspace, panel, recessed, raised], 3.15, dark);

    let line = raw_line.unwrap_or_else(|| panel.mix(ink, if dark { 0.18 } else { 0.14 }));
    let line_2 = line.mix(ink, if dark { 0.18 } else { 0.14 });
    let rule = line_2.mix(ink, if dark { 0.18 } else { 0.16 });

    let make_status = |raw: Option<&str>,
                       fallback_light: Rgb,
                       fallback_dark: Rgb|
     -> Result<(Rgb, Rgb, Rgb), CustomThemeError> {
        let base = match raw {
            Some(hex) => Rgb::from_hex(hex)?,
            None => {
                if dark {
                    fallback_dark
                } else {
                    fallback_light
                }
            }
        };
        let (fill, on_fill) = repair_accent_for_on_color(base, dark);
        let soft = if dark {
            fill.mix(workspace, 0.74)
        } else {
            fill.mix(panel, 0.86)
        };
        Ok((fill, on_fill, soft))
    };

    let (info, on_info, info_soft) = make_status(
        seed.info.as_deref(),
        Rgb {
            r: 30,
            g: 95,
            b: 162,
        },
        Rgb {
            r: 122,
            g: 196,
            b: 255,
        },
    )?;
    let (live, on_live, live_soft) = make_status(
        seed.live.as_deref(),
        Rgb {
            r: 12,
            g: 124,
            b: 122,
        },
        Rgb {
            r: 78,
            g: 214,
            b: 204,
        },
    )?;
    let (caution, on_caution, caution_soft) = make_status(
        seed.caution.as_deref(),
        Rgb {
            r: 168,
            g: 102,
            b: 10,
        },
        Rgb {
            r: 245,
            g: 185,
            b: 66,
        },
    )?;
    let (success, on_success, success_soft) = make_status(
        seed.success.as_deref(),
        Rgb {
            r: 24,
            g: 125,
            b: 72,
        },
        Rgb {
            r: 94,
            g: 212,
            b: 138,
        },
    )?;

    let make_badge = |tone: Rgb| -> (Rgb, Rgb) {
        let fill = if dark {
            tone.mix(workspace, 0.64)
        } else {
            tone.mix(panel, 0.76)
        };
        let content = ensure_contrast_against(
            if dark {
                tone.mix(WHITE, 0.72)
            } else {
                tone.mix(BLACK, 0.35)
            },
            &[fill],
            4.8,
            dark,
        );
        (fill, content)
    };

    let (badge_primary_fill, badge_primary_content) = make_badge(accent);
    let (badge_neutral_fill, badge_neutral_content) = make_badge(secondary);
    let (badge_info_fill, badge_info_content) = make_badge(info);
    let (badge_live_fill, badge_live_content) = make_badge(live);
    let (badge_caution_fill, badge_caution_content) = make_badge(caution);
    let (badge_success_fill, badge_success_content) = make_badge(success);

    let chrome_shade = if dark {
        workspace.mix(BLACK, 0.35)
    } else {
        workspace.mix(ink, 0.14)
    };
    let note = if dark {
        accent.mix(panel, 0.70)
    } else {
        accent.mix(panel, 0.80)
    };

    let tokens = ThemeTokens {
        workspace: workspace.to_hex(),
        panel: panel.to_hex(),
        raised: raised.to_hex(),
        recessed: recessed.to_hex(),
        chrome_shade: chrome_shade.to_hex(),
        note: note.to_hex(),
        ink: ink.to_hex(),
        secondary: secondary.to_hex(),
        muted: muted.to_hex(),
        accent: accent.to_hex(),
        accent_hover: accent_hover.to_hex(),
        on_accent: on_accent.to_hex(),
        accent_soft: accent_soft.to_hex(),
        focus: focus.to_hex(),
        line: line.to_hex(),
        line_2: line_2.to_hex(),
        rule: rule.to_hex(),
        info: info.to_hex(),
        on_info: on_info.to_hex(),
        info_soft: info_soft.to_hex(),
        live: live.to_hex(),
        on_live: on_live.to_hex(),
        live_soft: live_soft.to_hex(),
        caution: caution.to_hex(),
        on_caution: on_caution.to_hex(),
        caution_soft: caution_soft.to_hex(),
        success: success.to_hex(),
        on_success: on_success.to_hex(),
        success_soft: success_soft.to_hex(),
        badge_primary_fill: badge_primary_fill.to_hex(),
        badge_primary_content: badge_primary_content.to_hex(),
        badge_neutral_fill: badge_neutral_fill.to_hex(),
        badge_neutral_content: badge_neutral_content.to_hex(),
        badge_info_fill: badge_info_fill.to_hex(),
        badge_info_content: badge_info_content.to_hex(),
        badge_live_fill: badge_live_fill.to_hex(),
        badge_live_content: badge_live_content.to_hex(),
        badge_caution_fill: badge_caution_fill.to_hex(),
        badge_caution_content: badge_caution_content.to_hex(),
        badge_success_fill: badge_success_fill.to_hex(),
        badge_success_content: badge_success_content.to_hex(),
        glass: panel.to_rgba(if dark { 0.92 } else { 0.88 }),
        glass_edge: ink.to_rgba(if dark { 0.16 } else { 0.12 }),
        scrim: chrome_shade.to_rgba(if dark { 0.50 } else { 0.30 }),
    };
    verify_theme_tokens_contrast(&tokens).map_err(CustomThemeError::InvalidInput)?;
    Ok(tokens)
}

/// Verify that a `ThemeTokens` instance satisfies every WCAG 2.1 contrast requirement.
pub fn verify_theme_tokens_contrast(tokens: &ThemeTokens) -> Result<(), String> {
    let ws = Rgb::from_hex(&tokens.workspace).map_err(|e| e.to_string())?;
    let panel = Rgb::from_hex(&tokens.panel).map_err(|e| e.to_string())?;
    let raised = Rgb::from_hex(&tokens.raised).map_err(|e| e.to_string())?;
    let recessed = Rgb::from_hex(&tokens.recessed).map_err(|e| e.to_string())?;

    for (text_name, text_hex) in [
        ("ink", &tokens.ink),
        ("secondary", &tokens.secondary),
        ("muted", &tokens.muted),
    ] {
        let fg = Rgb::from_hex(text_hex).map_err(|e| e.to_string())?;
        for (bg_name, bg) in [("workspace", ws), ("panel", panel), ("recessed", recessed)] {
            let ratio = fg.contrast(bg);
            if ratio < 4.5 {
                return Err(format!(
                    "{text_name} on {bg_name} contrast {ratio:.2} < 4.5"
                ));
            }
        }
    }

    for (label, fg_hex, bg_hex) in [
        ("on_accent/accent", &tokens.on_accent, &tokens.accent),
        ("on_info/info", &tokens.on_info, &tokens.info),
        ("on_live/live", &tokens.on_live, &tokens.live),
        ("on_caution/caution", &tokens.on_caution, &tokens.caution),
        ("on_success/success", &tokens.on_success, &tokens.success),
        (
            "badge_primary",
            &tokens.badge_primary_content,
            &tokens.badge_primary_fill,
        ),
        (
            "badge_neutral",
            &tokens.badge_neutral_content,
            &tokens.badge_neutral_fill,
        ),
        (
            "badge_info",
            &tokens.badge_info_content,
            &tokens.badge_info_fill,
        ),
        (
            "badge_live",
            &tokens.badge_live_content,
            &tokens.badge_live_fill,
        ),
        (
            "badge_caution",
            &tokens.badge_caution_content,
            &tokens.badge_caution_fill,
        ),
        (
            "badge_success",
            &tokens.badge_success_content,
            &tokens.badge_success_fill,
        ),
    ] {
        let fg = Rgb::from_hex(fg_hex).map_err(|e| e.to_string())?;
        let bg = Rgb::from_hex(bg_hex).map_err(|e| e.to_string())?;
        let ratio = fg.contrast(bg);
        if ratio < 4.5 {
            return Err(format!("{label} contrast {ratio:.2} < 4.5"));
        }
    }

    let focus = Rgb::from_hex(&tokens.focus).map_err(|e| e.to_string())?;
    for (bg_name, bg) in [
        ("workspace", ws),
        ("panel", panel),
        ("recessed", recessed),
        ("raised", raised),
    ] {
        let ratio = focus.contrast(bg);
        if ratio < 3.0 {
            return Err(format!("focus on {bg_name} contrast {ratio:.2} < 3.0"));
        }
    }
    Ok(())
}

/// Verify and list every WCAG 2.1 contrast issue in a `ThemeTokens` set without modifying it.
pub fn check_palette_contrast(
    tokens: &ThemeTokens,
    mode: &str,
) -> Result<Vec<ContrastIssue>, CustomThemeError> {
    let ws = Rgb::from_hex(&tokens.workspace)?;
    let panel = Rgb::from_hex(&tokens.panel)?;
    let raised = Rgb::from_hex(&tokens.raised)?;
    let recessed = Rgb::from_hex(&tokens.recessed)?;
    let mut issues = Vec::new();
    let round2 = |r: f64| (r * 100.0).round() / 100.0;

    for (text_name, text_hex) in [
        ("ink", &tokens.ink),
        ("secondary", &tokens.secondary),
        ("muted", &tokens.muted),
    ] {
        let fg = Rgb::from_hex(text_hex)?;
        for (bg_name, bg) in [("workspace", ws), ("panel", panel), ("recessed", recessed)] {
            let ratio = fg.contrast(bg);
            if ratio < 4.5 {
                issues.push(ContrastIssue {
                    mode: mode.to_owned(),
                    pair: format!("{text_name} / {bg_name}"),
                    ratio: round2(ratio),
                    required: 4.5,
                });
            }
        }
    }

    for (label, fg_hex, bg_hex) in [
        ("on_accent / accent", &tokens.on_accent, &tokens.accent),
        ("on_info / info", &tokens.on_info, &tokens.info),
        ("on_live / live", &tokens.on_live, &tokens.live),
        ("on_caution / caution", &tokens.on_caution, &tokens.caution),
        ("on_success / success", &tokens.on_success, &tokens.success),
        (
            "badge_primary",
            &tokens.badge_primary_content,
            &tokens.badge_primary_fill,
        ),
        (
            "badge_neutral",
            &tokens.badge_neutral_content,
            &tokens.badge_neutral_fill,
        ),
        (
            "badge_info",
            &tokens.badge_info_content,
            &tokens.badge_info_fill,
        ),
        (
            "badge_live",
            &tokens.badge_live_content,
            &tokens.badge_live_fill,
        ),
        (
            "badge_caution",
            &tokens.badge_caution_content,
            &tokens.badge_caution_fill,
        ),
        (
            "badge_success",
            &tokens.badge_success_content,
            &tokens.badge_success_fill,
        ),
    ] {
        let fg = Rgb::from_hex(fg_hex)?;
        let bg = Rgb::from_hex(bg_hex)?;
        let ratio = fg.contrast(bg);
        if ratio < 4.5 {
            issues.push(ContrastIssue {
                mode: mode.to_owned(),
                pair: label.to_owned(),
                ratio: round2(ratio),
                required: 4.5,
            });
        }
    }

    let focus = Rgb::from_hex(&tokens.focus)?;
    for (bg_name, bg) in [
        ("workspace", ws),
        ("panel", panel),
        ("recessed", recessed),
        ("raised", raised),
    ] {
        let ratio = focus.contrast(bg);
        if ratio < 3.0 {
            issues.push(ContrastIssue {
                mode: mode.to_owned(),
                pair: format!("focus / {bg_name}"),
                ratio: round2(ratio),
                required: 3.0,
            });
        }
    }
    Ok(issues)
}

/// Derive a full `ThemeTokens` set while keeping every user-picked color verbatim (issue #2394).
pub fn derive_manual_palette(
    seed: &PaletteSeed,
    dark: bool,
) -> Result<ThemeTokens, CustomThemeError> {
    let workspace = Rgb::from_hex(&seed.workspace)?;
    let panel = Rgb::from_hex(&seed.panel)?;
    let raised = match seed.raised.as_deref() {
        Some(hex) => Rgb::from_hex(hex)?,
        None => {
            if dark {
                panel.mix(WHITE, 0.08)
            } else {
                panel.mix(workspace, 0.45)
            }
        }
    };
    let recessed = match seed.recessed.as_deref() {
        Some(hex) => Rgb::from_hex(hex)?,
        None => {
            if dark {
                workspace.mix(BLACK, 0.15)
            } else {
                workspace.mix(Rgb::from_hex(&seed.accent)?, 0.07)
            }
        }
    };
    let ink = Rgb::from_hex(&seed.ink)?;
    let secondary = match seed.secondary.as_deref() {
        Some(hex) => Rgb::from_hex(hex)?,
        None => ink.mix(panel, 0.28),
    };
    let muted = match seed.muted.as_deref() {
        Some(hex) => Rgb::from_hex(hex)?,
        None => ink.mix(panel, 0.45),
    };
    let accent = Rgb::from_hex(&seed.accent)?;
    let on_accent = match seed.on_accent.as_deref() {
        Some(hex) => Rgb::from_hex(hex)?,
        None => best_on_color(None, accent, 4.6),
    };
    let accent_hover = if dark {
        accent.mix(WHITE, 0.16)
    } else {
        accent.mix(BLACK, 0.18)
    };
    let accent_soft = if dark {
        accent.mix(workspace, 0.72)
    } else {
        accent.mix(panel, 0.84)
    };
    let focus = accent;
    let line = match seed.line.as_deref() {
        Some(hex) => Rgb::from_hex(hex)?,
        None => panel.mix(ink, if dark { 0.18 } else { 0.14 }),
    };
    let line_2 = line.mix(ink, if dark { 0.18 } else { 0.14 });
    let rule = line_2.mix(ink, if dark { 0.18 } else { 0.16 });

    let make_status = |raw: Option<&str>,
                       fallback_light: Rgb,
                       fallback_dark: Rgb|
     -> Result<(Rgb, Rgb, Rgb), CustomThemeError> {
        let fill = match raw {
            Some(hex) => Rgb::from_hex(hex)?,
            None => {
                if dark {
                    fallback_dark
                } else {
                    fallback_light
                }
            }
        };
        let on_fill = best_on_color(None, fill, 4.6);
        let soft = if dark {
            fill.mix(workspace, 0.74)
        } else {
            fill.mix(panel, 0.86)
        };
        Ok((fill, on_fill, soft))
    };

    let (info, on_info, info_soft) = make_status(
        seed.info.as_deref(),
        Rgb {
            r: 30,
            g: 95,
            b: 162,
        },
        Rgb {
            r: 122,
            g: 196,
            b: 255,
        },
    )?;
    let (live, on_live, live_soft) = make_status(
        seed.live.as_deref(),
        Rgb {
            r: 12,
            g: 124,
            b: 122,
        },
        Rgb {
            r: 78,
            g: 214,
            b: 204,
        },
    )?;
    let (caution, on_caution, caution_soft) = make_status(
        seed.caution.as_deref(),
        Rgb {
            r: 168,
            g: 102,
            b: 10,
        },
        Rgb {
            r: 245,
            g: 185,
            b: 66,
        },
    )?;
    let (success, on_success, success_soft) = make_status(
        seed.success.as_deref(),
        Rgb {
            r: 24,
            g: 125,
            b: 72,
        },
        Rgb {
            r: 94,
            g: 212,
            b: 138,
        },
    )?;

    let make_badge = |tone: Rgb| -> (Rgb, Rgb) {
        let fill = if dark {
            tone.mix(workspace, 0.64)
        } else {
            tone.mix(panel, 0.76)
        };
        let content = best_on_color(
            Some(if dark {
                tone.mix(WHITE, 0.72)
            } else {
                tone.mix(BLACK, 0.35)
            }),
            fill,
            4.8,
        );
        (fill, content)
    };

    let (badge_primary_fill, badge_primary_content) = make_badge(accent);
    let (badge_neutral_fill, badge_neutral_content) = make_badge(secondary);
    let (badge_info_fill, badge_info_content) = make_badge(info);
    let (badge_live_fill, badge_live_content) = make_badge(live);
    let (badge_caution_fill, badge_caution_content) = make_badge(caution);
    let (badge_success_fill, badge_success_content) = make_badge(success);

    let chrome_shade = if dark {
        workspace.mix(BLACK, 0.35)
    } else {
        workspace.mix(ink, 0.14)
    };
    let note = if dark {
        accent.mix(panel, 0.70)
    } else {
        accent.mix(panel, 0.80)
    };

    Ok(ThemeTokens {
        workspace: workspace.to_hex(),
        panel: panel.to_hex(),
        raised: raised.to_hex(),
        recessed: recessed.to_hex(),
        chrome_shade: chrome_shade.to_hex(),
        note: note.to_hex(),
        ink: ink.to_hex(),
        secondary: secondary.to_hex(),
        muted: muted.to_hex(),
        accent: accent.to_hex(),
        accent_hover: accent_hover.to_hex(),
        on_accent: on_accent.to_hex(),
        accent_soft: accent_soft.to_hex(),
        focus: focus.to_hex(),
        line: line.to_hex(),
        line_2: line_2.to_hex(),
        rule: rule.to_hex(),
        info: info.to_hex(),
        on_info: on_info.to_hex(),
        info_soft: info_soft.to_hex(),
        live: live.to_hex(),
        on_live: on_live.to_hex(),
        live_soft: live_soft.to_hex(),
        caution: caution.to_hex(),
        on_caution: on_caution.to_hex(),
        caution_soft: caution_soft.to_hex(),
        success: success.to_hex(),
        on_success: on_success.to_hex(),
        success_soft: success_soft.to_hex(),
        badge_primary_fill: badge_primary_fill.to_hex(),
        badge_primary_content: badge_primary_content.to_hex(),
        badge_neutral_fill: badge_neutral_fill.to_hex(),
        badge_neutral_content: badge_neutral_content.to_hex(),
        badge_info_fill: badge_info_fill.to_hex(),
        badge_info_content: badge_info_content.to_hex(),
        badge_live_fill: badge_live_fill.to_hex(),
        badge_live_content: badge_live_content.to_hex(),
        badge_caution_fill: badge_caution_fill.to_hex(),
        badge_caution_content: badge_caution_content.to_hex(),
        badge_success_fill: badge_success_fill.to_hex(),
        badge_success_content: badge_success_content.to_hex(),
        glass: panel.to_rgba(if dark { 0.92 } else { 0.88 }),
        glass_edge: ink.to_rgba(if dark { 0.16 } else { 0.12 }),
        scrim: chrome_shade.to_rgba(if dark { 0.50 } else { 0.30 }),
    })
}

fn validate_rgba_or_hex(raw: &str, label: &str) -> Result<String, CustomThemeError> {
    let trimmed = raw.trim();
    if trimmed.starts_with("rgba(") && trimmed.ends_with(')') {
        let inner = &trimmed[5..trimmed.len() - 1];
        let parts: Vec<_> = inner.split(',').map(str::trim).collect();
        if parts.len() == 4
            && parts[0..3].iter().all(|p| p.parse::<u8>().is_ok())
            && parts[3]
                .parse::<f64>()
                .is_ok_and(|a| (0.0..=1.0).contains(&a))
        {
            return Ok(trimmed.to_owned());
        }
        return Err(CustomThemeError::InvalidInput(format!(
            "Invalid rgba color for {label}: '{raw}'"
        )));
    }
    Ok(Rgb::from_hex(trimmed)?.to_hex())
}

/// Validate and normalize syntax of a manual `ThemeTokens` without shifting user colors.
pub fn validate_manual_theme_tokens(tokens: &ThemeTokens) -> Result<ThemeTokens, CustomThemeError> {
    let hex = |s: &str| -> Result<String, CustomThemeError> { Ok(Rgb::from_hex(s)?.to_hex()) };
    Ok(ThemeTokens {
        workspace: hex(&tokens.workspace)?,
        panel: hex(&tokens.panel)?,
        raised: hex(&tokens.raised)?,
        recessed: hex(&tokens.recessed)?,
        chrome_shade: hex(&tokens.chrome_shade)?,
        note: hex(&tokens.note)?,
        ink: hex(&tokens.ink)?,
        secondary: hex(&tokens.secondary)?,
        muted: hex(&tokens.muted)?,
        accent: hex(&tokens.accent)?,
        accent_hover: hex(&tokens.accent_hover)?,
        on_accent: hex(&tokens.on_accent)?,
        accent_soft: hex(&tokens.accent_soft)?,
        focus: hex(&tokens.focus)?,
        line: hex(&tokens.line)?,
        line_2: hex(&tokens.line_2)?,
        rule: hex(&tokens.rule)?,
        info: hex(&tokens.info)?,
        on_info: hex(&tokens.on_info)?,
        info_soft: hex(&tokens.info_soft)?,
        live: hex(&tokens.live)?,
        on_live: hex(&tokens.on_live)?,
        live_soft: hex(&tokens.live_soft)?,
        caution: hex(&tokens.caution)?,
        on_caution: hex(&tokens.on_caution)?,
        caution_soft: hex(&tokens.caution_soft)?,
        success: hex(&tokens.success)?,
        on_success: hex(&tokens.on_success)?,
        success_soft: hex(&tokens.success_soft)?,
        badge_primary_fill: hex(&tokens.badge_primary_fill)?,
        badge_primary_content: hex(&tokens.badge_primary_content)?,
        badge_neutral_fill: hex(&tokens.badge_neutral_fill)?,
        badge_neutral_content: hex(&tokens.badge_neutral_content)?,
        badge_info_fill: hex(&tokens.badge_info_fill)?,
        badge_info_content: hex(&tokens.badge_info_content)?,
        badge_live_fill: hex(&tokens.badge_live_fill)?,
        badge_live_content: hex(&tokens.badge_live_content)?,
        badge_caution_fill: hex(&tokens.badge_caution_fill)?,
        badge_caution_content: hex(&tokens.badge_caution_content)?,
        badge_success_fill: hex(&tokens.badge_success_fill)?,
        badge_success_content: hex(&tokens.badge_success_content)?,
        glass: validate_rgba_or_hex(&tokens.glass, "glass")?,
        glass_edge: validate_rgba_or_hex(&tokens.glass_edge, "glass_edge")?,
        scrim: validate_rgba_or_hex(&tokens.scrim, "scrim")?,
    })
}

/// Normalize a full `ThemeTokens` input (repairing contrast if the caller supplied raw colors).
pub fn repair_theme_tokens(
    tokens: &ThemeTokens,
    dark: bool,
) -> Result<ThemeTokens, CustomThemeError> {
    let seed = PaletteSeed {
        workspace: tokens.workspace.clone(),
        panel: tokens.panel.clone(),
        raised: Some(tokens.raised.clone()),
        recessed: Some(tokens.recessed.clone()),
        ink: tokens.ink.clone(),
        secondary: Some(tokens.secondary.clone()),
        muted: Some(tokens.muted.clone()),
        accent: tokens.accent.clone(),
        on_accent: Some(tokens.on_accent.clone()),
        line: Some(tokens.line.clone()),
        info: Some(tokens.info.clone()),
        live: Some(tokens.live.clone()),
        caution: Some(tokens.caution.clone()),
        success: Some(tokens.success.clone()),
    };
    normalize_and_repair_palette(&seed, dark)
}

fn validate_theme_id(id: &str) -> Result<(), CustomThemeError> {
    let valid = !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !id.starts_with('-')
        && !id.ends_with('-');
    if !valid {
        return Err(CustomThemeError::InvalidInput(format!(
            "Invalid custom theme identifier: '{id}'"
        )));
    }
    Ok(())
}

fn validate_staging_token(token: &str) -> Result<(), CustomThemeError> {
    let valid = (8..=64).contains(&token.len())
        && token
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !valid {
        return Err(CustomThemeError::InvalidInput(
            "Invalid background staging token".into(),
        ));
    }
    Ok(())
}

fn validate_bounded_text(
    value: &str,
    max_chars: usize,
    label: &str,
) -> Result<String, CustomThemeError> {
    let trimmed = value.trim();
    if trimmed.chars().count() > max_chars {
        return Err(CustomThemeError::InvalidInput(format!(
            "{label} must be at most {max_chars} characters"
        )));
    }
    Ok(trimmed.to_owned())
}

fn slugify_name(name: &str) -> String {
    let mut out = String::new();
    let mut last_dash = true;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
        if out.len() >= 48 {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "custom-scheme".to_owned()
    } else {
        trimmed
    }
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn extension_for_sniffed(
    sniffed: Sniffed,
) -> Result<(&'static str, &'static str), CustomThemeError> {
    match sniffed {
        Sniffed::Png => Ok(("png", "image/png")),
        Sniffed::Jpeg => Ok(("jpg", "image/jpeg")),
        Sniffed::Webp => Ok(("webp", "image/webp")),
        Sniffed::Svg => Err(CustomThemeError::InvalidInput(
            "SVG images are not allowed for workspace backgrounds; use PNG, JPEG, or WebP".into(),
        )),
        other => Err(CustomThemeError::InvalidInput(format!(
            "Unsupported background image format ({}); use PNG, JPEG, or WebP",
            other.media_type()
        ))),
    }
}

pub fn validate_raster_background(
    bytes: &[u8],
) -> Result<(&'static str, &'static str), CustomThemeError> {
    if bytes.is_empty() {
        return Err(CustomThemeError::InvalidInput(
            "Background image is empty".into(),
        ));
    }
    if bytes.len() > MAX_BACKGROUND_BYTES {
        return Err(CustomThemeError::InvalidInput(format!(
            "Background image exceeds the {} MiB limit",
            MAX_BACKGROUND_BYTES / (1024 * 1024)
        )));
    }
    let sniffed = sniff(bytes).ok_or_else(|| {
        CustomThemeError::InvalidInput(
            "Unrecognized image format; upload a PNG, JPEG, or WebP image".into(),
        )
    })?;
    extension_for_sniffed(sniffed)
}

/// Device-local store for user-generated custom color schemes and backgrounds.
pub struct CustomThemeStore {
    root: PathBuf,
    backgrounds_dir: PathBuf,
    staging_dir: PathBuf,
    state: Mutex<Result<CustomThemesSnapshot, String>>,
    #[cfg(test)]
    illustration_override: Mutex<Option<Arc<dyn IllustrationBackend>>>,
}

impl CustomThemeStore {
    pub fn open(data_dir: &Path) -> Self {
        let root = data_dir.join("custom-themes");
        let backgrounds_dir = root.join("backgrounds");
        let staging_dir = root.join("staging");
        let index_path = root.join(INDEX_FILE);
        let initial = match crate::library_fs::read(&index_path) {
            Ok(bytes) => match serde_json::from_slice::<CustomThemesSnapshot>(&bytes) {
                Ok(mut snap) => {
                    if snap.schema_version < INDEX_SCHEMA_VERSION {
                        if snap.workspace_background.is_none() {
                            if let Some(active_id) = snap.active_theme_id.clone() {
                                if let Some(theme) = snap.themes.iter().find(|t| t.id == active_id)
                                {
                                    if let Some(bg) = theme.background.clone() {
                                        if backgrounds_dir.join(&bg.filename).exists() {
                                            snap.workspace_background = Some(bg);
                                            if snap.workspace_background_prompt.is_empty() {
                                                snap.workspace_background_prompt =
                                                    theme.background_prompt.clone();
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        snap.schema_version = INDEX_SCHEMA_VERSION;
                    }
                    Ok(snap)
                }
                Err(_) => Err(format!(
                    "Custom themes index is invalid; repair {INDEX_FILE}"
                )),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Ok(CustomThemesSnapshot::default())
            }
            Err(e) => Err(format!("Cannot read {INDEX_FILE}: {e}")),
        };
        Self {
            root,
            backgrounds_dir,
            staging_dir,
            state: Mutex::new(initial),
            #[cfg(test)]
            illustration_override: Mutex::new(None),
        }
    }

    #[cfg(test)]
    pub(crate) fn set_illustration_override(&self, backend: Option<Arc<dyn IllustrationBackend>>) {
        *self
            .illustration_override
            .lock()
            .expect("illustration override lock") = backend;
    }

    #[cfg(test)]
    pub(crate) fn illustration_override(&self) -> Option<Arc<dyn IllustrationBackend>> {
        self.illustration_override
            .lock()
            .expect("illustration override lock")
            .clone()
    }

    pub fn snapshot(&self) -> Result<CustomThemesSnapshot, CustomThemeError> {
        self.state
            .lock()
            .expect("custom themes lock")
            .clone()
            .map_err(CustomThemeError::Storage)
    }

    fn persist_locked(&self, next: &CustomThemesSnapshot) -> Result<(), CustomThemeError> {
        let bytes = serde_json::to_vec_pretty(next)
            .map_err(|e| CustomThemeError::Storage(e.to_string()))?;
        atomic_write_owner_only(&self.root.join(INDEX_FILE), &bytes)
            .map_err(|e| CustomThemeError::Storage(e.to_string()))?;
        Ok(())
    }

    fn prune_staging(&self) {
        let Ok(entries) = fs::read_dir(&self.staging_dir) else {
            return;
        };
        let now = SystemTime::now();
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let Ok(modified) = meta.modified() else {
                continue;
            };
            if now.duration_since(modified).unwrap_or_default() > STAGING_TTL {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    pub fn stage_background(
        &self,
        bytes: &[u8],
        source: BackgroundSource,
        model_id: Option<String>,
    ) -> Result<StagedBackground, CustomThemeError> {
        let (ext, media_type) = validate_raster_background(bytes)?;
        self.prune_staging();
        let token = crate::document_screenshot::new_request_id();
        validate_staging_token(&token)?;
        let filename = format!("{token}.{ext}");
        let file_path = self.staging_dir.join(&filename);
        atomic_write_owner_only(&file_path, bytes)
            .map_err(|e| CustomThemeError::Storage(e.to_string()))?;
        let record = StagedBackgroundRecord {
            filename,
            media_type: media_type.to_owned(),
            byte_len: bytes.len(),
            source,
            model_id: model_id.clone(),
            created_at: now_epoch_secs(),
        };
        let meta_bytes =
            serde_json::to_vec(&record).map_err(|e| CustomThemeError::Storage(e.to_string()))?;
        atomic_write_owner_only(&self.staging_dir.join(format!("{token}.json")), &meta_bytes)
            .map_err(|e| CustomThemeError::Storage(e.to_string()))?;
        Ok(StagedBackground {
            token,
            media_type: media_type.to_owned(),
            byte_len: bytes.len(),
            source,
            model_id,
        })
    }

    fn load_staged_record(
        &self,
        token: &str,
    ) -> Result<(StagedBackgroundRecord, PathBuf), CustomThemeError> {
        validate_staging_token(token)?;
        let meta_path = self.staging_dir.join(format!("{token}.json"));
        let meta_bytes = crate::library_fs::read(&meta_path).map_err(|_| {
            CustomThemeError::NotFound("Staged background image was not found".into())
        })?;
        let record: StagedBackgroundRecord = serde_json::from_slice(&meta_bytes).map_err(|_| {
            CustomThemeError::Storage("Staged background metadata is invalid".into())
        })?;
        let data_path = self.staging_dir.join(&record.filename);
        if !data_path.exists() {
            return Err(CustomThemeError::NotFound(
                "Staged background image file is missing".into(),
            ));
        }
        Ok((record, data_path))
    }

    fn promote_staged_background(
        &self,
        theme_id: &str,
        token: &str,
    ) -> Result<BackgroundMeta, CustomThemeError> {
        let (record, src_path) = self.load_staged_record(token)?;
        let bytes = crate::library_fs::read(&src_path)
            .map_err(|e| CustomThemeError::Storage(e.to_string()))?;
        let (ext, media_type) = validate_raster_background(&bytes)?;
        let filename = format!("{theme_id}-{}.{ext}", &token[..token.len().min(8)]);
        let dest_path = self.backgrounds_dir.join(&filename);
        atomic_write_owner_only(&dest_path, &bytes)
            .map_err(|e| CustomThemeError::Storage(e.to_string()))?;
        let _ = fs::remove_file(&src_path);
        let _ = fs::remove_file(self.staging_dir.join(format!("{token}.json")));
        Ok(BackgroundMeta {
            filename,
            media_type: media_type.to_owned(),
            byte_len: bytes.len(),
            source: record.source,
            model_id: record.model_id,
        })
    }

    pub fn read_staged_background(
        &self,
        token: &str,
    ) -> Result<(Vec<u8>, String), CustomThemeError> {
        let (record, path) = self.load_staged_record(token)?;
        let bytes =
            crate::library_fs::read(&path).map_err(|e| CustomThemeError::Storage(e.to_string()))?;
        Ok((bytes, record.media_type))
    }

    pub fn read_background(&self, id: &str) -> Result<(Vec<u8>, String), CustomThemeError> {
        validate_theme_id(id)?;
        let snap = self.snapshot()?;
        let theme =
            snap.themes.iter().find(|t| t.id == id).ok_or_else(|| {
                CustomThemeError::NotFound(format!("Custom theme '{id}' not found"))
            })?;
        let bg = theme.background.as_ref().ok_or_else(|| {
            CustomThemeError::NotFound("This custom theme has no background image".into())
        })?;
        let path = self.backgrounds_dir.join(&bg.filename);
        let bytes = crate::library_fs::read(&path)
            .map_err(|_| CustomThemeError::NotFound("Background image file is missing".into()))?;
        Ok((bytes, bg.media_type.clone()))
    }

    pub fn set_workspace_background(
        &self,
        token: &str,
        prompt: Option<String>,
    ) -> Result<CustomThemesSnapshot, CustomThemeError> {
        let mut guard = self.state.lock().expect("custom themes lock");
        let current = guard
            .as_ref()
            .map_err(|e| CustomThemeError::Storage(e.clone()))?;
        let mut next = current.clone();
        let next_prompt = match prompt {
            Some(p) => Some(validate_bounded_text(
                &p,
                MAX_PROMPT_CHARS,
                "Background prompt",
            )?),
            None => None,
        };
        let old_filename = next
            .workspace_background
            .as_ref()
            .map(|b| b.filename.clone());
        let promoted = self.promote_staged_background("workspace-backdrop", token.trim())?;
        next.workspace_background = Some(promoted.clone());
        if let Some(p) = next_prompt {
            next.workspace_background_prompt = p;
        }
        next.schema_version = INDEX_SCHEMA_VERSION;
        self.persist_locked(&next)?;
        if let Some(old_name) = old_filename {
            let still_referenced = old_name == promoted.filename
                || next.themes.iter().any(|t| {
                    t.background
                        .as_ref()
                        .is_some_and(|b| b.filename == old_name)
                });
            if !still_referenced {
                let _ = fs::remove_file(self.backgrounds_dir.join(old_name));
            }
        }
        *guard = Ok(next.clone());
        Ok(next)
    }

    pub fn remove_workspace_background(&self) -> Result<CustomThemesSnapshot, CustomThemeError> {
        let mut guard = self.state.lock().expect("custom themes lock");
        let current = guard
            .as_ref()
            .map_err(|e| CustomThemeError::Storage(e.clone()))?;
        let mut next = current.clone();
        let old_filename = next
            .workspace_background
            .as_ref()
            .map(|b| b.filename.clone());
        next.workspace_background = None;
        next.schema_version = INDEX_SCHEMA_VERSION;
        self.persist_locked(&next)?;
        if let Some(old_name) = old_filename {
            let still_referenced = next.themes.iter().any(|t| {
                t.background
                    .as_ref()
                    .is_some_and(|b| b.filename == old_name)
            });
            if !still_referenced {
                let _ = fs::remove_file(self.backgrounds_dir.join(old_name));
            }
        }
        *guard = Ok(next.clone());
        Ok(next)
    }

    pub fn read_workspace_background(&self) -> Result<(Vec<u8>, String), CustomThemeError> {
        let snap = self.snapshot()?;
        let bg = snap.workspace_background.as_ref().ok_or_else(|| {
            CustomThemeError::NotFound("No workspace background image is configured".into())
        })?;
        let path = self.backgrounds_dir.join(&bg.filename);
        let bytes = crate::library_fs::read(&path).map_err(|_| {
            CustomThemeError::NotFound("Workspace background image file is missing".into())
        })?;
        Ok((bytes, bg.media_type.clone()))
    }

    fn unique_id(existing: &[CustomTheme], name: &str) -> String {
        let base = slugify_name(name);
        if !existing.iter().any(|t| t.id == base) {
            return base;
        }
        for n in 2..=1000 {
            let candidate = format!("{base}-{n}");
            if candidate.len() <= 64 && !existing.iter().any(|t| t.id == candidate) {
                return candidate;
            }
        }
        format!(
            "theme-{}",
            &crate::document_screenshot::new_request_id()[..8]
        )
    }

    pub fn create(
        &self,
        input: CreateThemeInput,
    ) -> Result<(CustomTheme, CustomThemesSnapshot), CustomThemeError> {
        let name = validate_bounded_text(&input.name, MAX_NAME_CHARS, "Name")?;
        if name.is_empty() {
            return Err(CustomThemeError::InvalidInput(
                "Scheme name is required".into(),
            ));
        }
        let description =
            validate_bounded_text(&input.description, MAX_DESCRIPTION_CHARS, "Description")?;
        let prompt = validate_bounded_text(&input.prompt, MAX_PROMPT_CHARS, "Prompt")?;
        let background_prompt = validate_bounded_text(
            &input.background_prompt,
            MAX_PROMPT_CHARS,
            "Background prompt",
        )?;
        let (light, dark) = if input.preserve_manual_colors {
            (
                validate_manual_theme_tokens(&input.light)?,
                validate_manual_theme_tokens(&input.dark)?,
            )
        } else {
            (
                repair_theme_tokens(&input.light, false)?,
                repair_theme_tokens(&input.dark, true)?,
            )
        };

        let mut guard = self.state.lock().expect("custom themes lock");
        let current = guard
            .as_ref()
            .map_err(|e| CustomThemeError::Storage(e.clone()))?;
        if current.themes.len() >= MAX_CUSTOM_THEMES {
            return Err(CustomThemeError::LimitReached(format!(
                "At most {MAX_CUSTOM_THEMES} custom color schemes can be saved; delete one first"
            )));
        }
        let mut next = current.clone();
        let id = Self::unique_id(&next.themes, &name);
        validate_theme_id(&id)?;
        let background = match input.background_token.as_deref() {
            Some(token) if !token.trim().is_empty() => {
                Some(self.promote_staged_background(&id, token.trim())?)
            }
            _ => None,
        };
        let now = now_epoch_secs();
        let theme = CustomTheme {
            id: id.clone(),
            name,
            description,
            prompt,
            background_prompt,
            light,
            dark,
            background,
            created_at: now,
            updated_at: now,
        };
        next.themes.push(theme.clone());
        if input.activate {
            next.active_theme_id = Some(id);
        }
        self.persist_locked(&next)?;
        *guard = Ok(next.clone());
        Ok((theme, next))
    }

    pub fn update(
        &self,
        id: &str,
        input: UpdateThemeInput,
    ) -> Result<(CustomTheme, CustomThemesSnapshot), CustomThemeError> {
        validate_theme_id(id)?;
        let mut guard = self.state.lock().expect("custom themes lock");
        let current = guard
            .as_ref()
            .map_err(|e| CustomThemeError::Storage(e.clone()))?;
        let mut next = current.clone();
        let pos =
            next.themes.iter().position(|t| t.id == id).ok_or_else(|| {
                CustomThemeError::NotFound(format!("Custom theme '{id}' not found"))
            })?;

        let mut updated = next.themes[pos].clone();
        if let Some(name) = input.name {
            let clean = validate_bounded_text(&name, MAX_NAME_CHARS, "Name")?;
            if clean.is_empty() {
                return Err(CustomThemeError::InvalidInput(
                    "Scheme name is required".into(),
                ));
            }
            updated.name = clean;
        }
        if let Some(description) = input.description {
            updated.description =
                validate_bounded_text(&description, MAX_DESCRIPTION_CHARS, "Description")?;
        }
        if let Some(prompt) = input.prompt {
            updated.prompt = validate_bounded_text(&prompt, MAX_PROMPT_CHARS, "Prompt")?;
        }
        if let Some(background_prompt) = input.background_prompt {
            updated.background_prompt =
                validate_bounded_text(&background_prompt, MAX_PROMPT_CHARS, "Background prompt")?;
        }
        if let Some(light) = input.light {
            updated.light = if input.preserve_manual_colors {
                validate_manual_theme_tokens(&light)?
            } else {
                repair_theme_tokens(&light, false)?
            };
        }
        if let Some(dark) = input.dark {
            updated.dark = if input.preserve_manual_colors {
                validate_manual_theme_tokens(&dark)?
            } else {
                repair_theme_tokens(&dark, true)?
            };
        }
        let old_bg_filename = updated.background.as_ref().map(|b| b.filename.clone());
        if input.remove_background {
            updated.background = None;
        } else if let Some(token) = input.background_token.as_deref() {
            if !token.trim().is_empty() {
                updated.background = Some(self.promote_staged_background(id, token.trim())?);
            }
        }
        updated.updated_at = now_epoch_secs();
        next.themes[pos] = updated.clone();
        self.persist_locked(&next)?;
        if let Some(old_name) = old_bg_filename {
            let still_used = updated
                .background
                .as_ref()
                .is_some_and(|b| b.filename == old_name)
                || next
                    .workspace_background
                    .as_ref()
                    .is_some_and(|w| w.filename == old_name);
            if !still_used {
                let _ = fs::remove_file(self.backgrounds_dir.join(old_name));
            }
        }
        *guard = Ok(next.clone());
        Ok((updated, next))
    }

    pub fn delete(&self, id: &str) -> Result<CustomThemesSnapshot, CustomThemeError> {
        validate_theme_id(id)?;
        let mut guard = self.state.lock().expect("custom themes lock");
        let current = guard
            .as_ref()
            .map_err(|e| CustomThemeError::Storage(e.clone()))?;
        let mut next = current.clone();
        let pos =
            next.themes.iter().position(|t| t.id == id).ok_or_else(|| {
                CustomThemeError::NotFound(format!("Custom theme '{id}' not found"))
            })?;
        let removed = next.themes.remove(pos);
        if next.active_theme_id.as_deref() == Some(id) {
            next.active_theme_id = None;
        }
        self.persist_locked(&next)?;
        if let Some(bg) = removed.background {
            let still_workspace_bg = next
                .workspace_background
                .as_ref()
                .is_some_and(|w| w.filename == bg.filename);
            if !still_workspace_bg {
                let _ = fs::remove_file(self.backgrounds_dir.join(bg.filename));
            }
        }
        *guard = Ok(next.clone());
        Ok(next)
    }

    pub fn set_active(&self, id: Option<String>) -> Result<CustomThemesSnapshot, CustomThemeError> {
        if let Some(ref theme_id) = id {
            validate_theme_id(theme_id)?;
        }
        let mut guard = self.state.lock().expect("custom themes lock");
        let current = guard
            .as_ref()
            .map_err(|e| CustomThemeError::Storage(e.clone()))?;
        if let Some(ref theme_id) = id {
            if !current.themes.iter().any(|t| &t.id == theme_id) {
                return Err(CustomThemeError::NotFound(format!(
                    "Custom theme '{theme_id}' not found"
                )));
            }
        }
        let mut next = current.clone();
        next.active_theme_id = id;
        self.persist_locked(&next)?;
        *guard = Ok(next.clone());
        Ok(next)
    }
}

#[derive(Debug, Deserialize)]
struct AiPaletteResponse {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    background_prompt: String,
    light: PaletteSeed,
    dark: PaletteSeed,
}

fn extract_json_object(raw: &str) -> Result<&str, CustomThemeError> {
    let trimmed = raw.trim();
    let unfenced = if let Some(rest) = trimmed.strip_prefix("```") {
        let rest = rest.strip_prefix("json").unwrap_or(rest);
        let rest = rest.trim_start_matches(['\r', '\n']);
        rest.rsplit_once("```")
            .map(|(inner, _)| inner.trim())
            .unwrap_or(rest)
    } else {
        trimmed
    };
    let start = unfenced.find('{').ok_or_else(|| {
        CustomThemeError::GenerationFailed("Model did not return a JSON color scheme".into())
    })?;
    let end = unfenced.rfind('}').ok_or_else(|| {
        CustomThemeError::GenerationFailed("Model returned an incomplete JSON color scheme".into())
    })?;
    if end < start {
        return Err(CustomThemeError::GenerationFailed(
            "Model returned malformed JSON bounds".into(),
        ));
    }
    Ok(&unfenced[start..=end])
}

/// Generate or refine a custom light + dark color scheme using an `LlmClient`.
pub async fn generate_palette_with_client(
    client: &dyn LlmClient,
    prompt: &str,
    base: Option<&CustomThemeDraft>,
    refinement: Option<&str>,
) -> Result<CustomThemeDraft, CustomThemeError> {
    let clean_prompt = validate_bounded_text(prompt, MAX_PROMPT_CHARS, "Prompt")?;
    if clean_prompt.is_empty() && base.is_none() {
        return Err(CustomThemeError::InvalidInput(
            "Describe the color scheme you want to generate".into(),
        ));
    }
    let clean_refinement = refinement
        .map(|r| validate_bounded_text(r, MAX_PROMPT_CHARS, "Refinement"))
        .transpose()?
        .filter(|r| !r.is_empty());

    let system = "\
You design tasteful, cohesive light and dark UI color schemes for Papyrus, a calm writing studio.
Return ONLY valid JSON (no markdown fences, no commentary) matching this exact structure:
{
  \"name\": \"Short Scheme Name (2-4 words)\",
  \"description\": \"One short plain-language sentence describing the mood.\",
  \"background_prompt\": \"Subtle atmospheric abstract or scenic workspace backdrop prompt matching the palette, suitable behind frosted UI panels without busy text or clutter.\",
  \"light\": {
    \"workspace\": \"#rrggbb\",
    \"panel\": \"#rrggbb\",
    \"recessed\": \"#rrggbb\",
    \"ink\": \"#rrggbb\",
    \"secondary\": \"#rrggbb\",
    \"muted\": \"#rrggbb\",
    \"accent\": \"#rrggbb\",
    \"on_accent\": \"#rrggbb\",
    \"line\": \"#rrggbb\",
    \"info\": \"#rrggbb\",
    \"live\": \"#rrggbb\",
    \"caution\": \"#rrggbb\",
    \"success\": \"#rrggbb\"
  },
  \"dark\": {
    \"workspace\": \"#rrggbb\",
    \"panel\": \"#rrggbb\",
    \"recessed\": \"#rrggbb\",
    \"ink\": \"#rrggbb\",
    \"secondary\": \"#rrggbb\",
    \"muted\": \"#rrggbb\",
    \"accent\": \"#rrggbb\",
    \"on_accent\": \"#rrggbb\",
    \"line\": \"#rrggbb\",
    \"info\": \"#rrggbb\",
    \"live\": \"#rrggbb\",
    \"caution\": \"#rrggbb\",
    \"success\": \"#rrggbb\"
  }
}
Rules:
- All colors must be 6-digit hex strings (#rrggbb).
- Light mode uses bright paper/pastel workspace & panel surfaces with dark readable ink (>= 4.5:1 contrast).
- Dark mode uses deep low-luminance surfaces with crisp light ink (>= 4.5:1 contrast).
- Ensure accent and status colors harmonize with the theme and preserve readability.";

    let user = if let Some(current) = base {
        let instruction = clean_refinement
            .as_deref()
            .unwrap_or("Refine and polish the palette while preserving its character.");
        format!(
            "Original prompt: {}\nCurrent scheme name: {}\nCurrent light workspace/panel/accent/ink: {} / {} / {} / {}\nCurrent dark workspace/panel/accent/ink: {} / {} / {} / {}\nRefinement request: {instruction}",
            if clean_prompt.is_empty() { &current.prompt } else { &clean_prompt },
            current.name,
            current.light.workspace,
            current.light.panel,
            current.light.accent,
            current.light.ink,
            current.dark.workspace,
            current.dark.panel,
            current.dark.accent,
            current.dark.ink,
        )
    } else if let Some(refinement_text) = clean_refinement.as_deref() {
        format!("Theme description: {clean_prompt}\nAdjustment: {refinement_text}")
    } else {
        format!("Theme description: {clean_prompt}")
    };

    let mut stream = client
        .chat_stream(ChatRequest {
            system: system.to_owned(),
            user,
        })
        .await
        .map_err(|e| CustomThemeError::GenerationFailed(e.to_string()))?;

    let mut raw_text = String::new();
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(part) => raw_text.push_str(&part),
            Err(err) => return Err(CustomThemeError::GenerationFailed(err.to_string())),
        }
    }

    let json_slice = extract_json_object(&raw_text)?;
    let parsed: AiPaletteResponse = serde_json::from_str(json_slice).map_err(|err| {
        CustomThemeError::GenerationFailed(format!(
            "Could not parse color scheme JSON from model response: {err}"
        ))
    })?;

    let name = validate_bounded_text(&parsed.name, MAX_NAME_CHARS, "Name")?;
    let name = if name.is_empty() {
        "Custom Scheme".to_owned()
    } else {
        name
    };
    let description =
        validate_bounded_text(&parsed.description, MAX_DESCRIPTION_CHARS, "Description")?;
    let background_prompt = validate_bounded_text(
        &parsed.background_prompt,
        MAX_PROMPT_CHARS,
        "Background prompt",
    )?;
    let light = normalize_and_repair_palette(&parsed.light, false)?;
    let dark = normalize_and_repair_palette(&parsed.dark, true)?;

    Ok(CustomThemeDraft {
        name,
        description,
        prompt: if clean_prompt.is_empty() {
            base.map(|b| b.prompt.clone()).unwrap_or_default()
        } else {
            clean_prompt
        },
        background_prompt,
        light,
        dark,
    })
}

/// Generate a subtle 16:9 workspace backdrop image via an `IllustrationBackend`.
pub async fn generate_background_with_backend(
    backend: &dyn IllustrationBackend,
    prompt: &str,
) -> Result<IllustrationResult, CustomThemeError> {
    let clean = validate_bounded_text(prompt, MAX_PROMPT_CHARS, "Background prompt")?;
    if clean.is_empty() {
        return Err(CustomThemeError::InvalidInput(
            "Enter a background image description first".into(),
        ));
    }
    let full_prompt = format!(
        "Calm, atmospheric, low-clutter desktop workspace wallpaper backdrop without any text, watermarks, or harsh high-contrast clutter: {clean}"
    );
    let result = backend
        .generate(&IllustrationRequest {
            prompt: full_prompt,
            aspect_ratio: Some("16:9".to_owned()),
            edit_image: None,
            reference_images: Vec::new(),
        })
        .await
        .map_err(|err| match err {
            IllustrationError::InvalidArgument(msg) => CustomThemeError::InvalidInput(msg),
            other => CustomThemeError::GenerationFailed(other.to_string()),
        })?;
    let _ = validate_raster_background(&result.bytes)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::ScriptedClient;

    fn sample_png_bytes() -> Vec<u8> {
        // Minimal 1x1 PNG
        vec![
            0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H',
            b'D', b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, b'I', b'D', b'A', b'T', 0x78,
            0x9c, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00,
            0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82,
        ]
    }

    #[test]
    fn ut_pap_1262_contrast_repair_enforces_wcag_ratios() {
        // CONFORMANCE: REQ-PAP-472 / UT-PAP-1262
        // COUNTEREXAMPLE: hostile low-contrast or inverted surfaces and inks leave
        // any required text, badge, on-accent, or focus pair below WCAG contrast thresholds.
        let hostile_light = PaletteSeed {
            workspace: "#111111".into(),
            panel: "#222222".into(),
            raised: Some("#181818".into()),
            recessed: Some("#090909".into()),
            ink: "#eeeeee".into(),
            secondary: Some("#cccccc".into()),
            muted: Some("#bbbbbb".into()),
            accent: "#f7f7a0".into(),
            on_accent: Some("#ffffff".into()),
            line: Some("#ffffff".into()),
            info: Some("#d9ecff".into()),
            live: Some("#ccfff9".into()),
            caution: Some("#fff3b0".into()),
            success: Some("#d8ffd8".into()),
        };
        let repaired_light = normalize_and_repair_palette(&hostile_light, false).unwrap();
        assert!(verify_theme_tokens_contrast(&repaired_light).is_ok());
        assert!(
            Rgb::from_hex(&repaired_light.workspace)
                .unwrap()
                .relative_luminance()
                >= 0.55
        );
        assert!(
            Rgb::from_hex(&repaired_light.panel)
                .unwrap()
                .relative_luminance()
                >= 0.55
        );

        let hostile_dark = PaletteSeed {
            workspace: "#ffffff".into(),
            panel: "#f4f4f4".into(),
            raised: Some("#eeeeee".into()),
            recessed: Some("#fafafa".into()),
            ink: "#101010".into(),
            secondary: Some("#202020".into()),
            muted: Some("#303030".into()),
            accent: "#0d0d12".into(),
            on_accent: Some("#000000".into()),
            line: Some("#000000".into()),
            info: Some("#0a1428".into()),
            live: Some("#062020".into()),
            caution: Some("#281a04".into()),
            success: Some("#062210".into()),
        };
        let repaired_dark = normalize_and_repair_palette(&hostile_dark, true).unwrap();
        assert!(verify_theme_tokens_contrast(&repaired_dark).is_ok());
        assert!(
            Rgb::from_hex(&repaired_dark.workspace)
                .unwrap()
                .relative_luminance()
                <= 0.25
        );
        assert!(
            Rgb::from_hex(&repaired_dark.panel)
                .unwrap()
                .relative_luminance()
                <= 0.25
        );
    }

    #[test]
    fn ut_pap_1262_store_crud_staging_and_validation() {
        // CONFORMANCE: REQ-PAP-472 / UT-PAP-1262
        // COUNTEREXAMPLE: SVG or path-traversal IDs are accepted, or deleting an
        // active custom scheme leaves active_theme_id pointing at a deleted ID.
        let dir = tempfile::tempdir().unwrap();
        let store = CustomThemeStore::open(dir.path());
        assert!(store.snapshot().unwrap().themes.is_empty());

        // SVG and oversized buffers must fail closed.
        assert!(store
            .stage_background(
                b"<svg xmlns='http://www.w3.org/2000/svg'></svg>",
                BackgroundSource::Upload,
                None
            )
            .is_err());
        assert!(store
            .stage_background(b"not an image", BackgroundSource::Upload, None)
            .is_err());
        let staged = store
            .stage_background(&sample_png_bytes(), BackgroundSource::Upload, None)
            .unwrap();
        assert_eq!(staged.media_type, "image/png");

        let seed = PaletteSeed {
            workspace: "#eff4f8".into(),
            panel: "#ffffff".into(),
            raised: None,
            recessed: None,
            ink: "#142030".into(),
            secondary: None,
            muted: None,
            accent: "#1c5d99".into(),
            on_accent: None,
            line: None,
            info: None,
            live: None,
            caution: None,
            success: None,
        };
        let light = normalize_and_repair_palette(&seed, false).unwrap();
        let dark = normalize_and_repair_palette(
            &PaletteSeed {
                workspace: "#0e1520".into(),
                panel: "#152030".into(),
                ink: "#f2f6fa".into(),
                accent: "#6cb8ff".into(),
                ..seed
            },
            true,
        )
        .unwrap();

        let (created, snap) = store
            .create(CreateThemeInput {
                name: "Nordic Mist".into(),
                description: "Cool slate and sea-glass.".into(),
                prompt: "Nordic sea mist".into(),
                background_prompt: "Soft Nordic coast fog".into(),
                light: light.clone(),
                dark: dark.clone(),
                background_token: Some(staged.token.clone()),
                activate: true,
                preserve_manual_colors: false,
            })
            .unwrap();
        assert_eq!(created.id, "nordic-mist");
        assert_eq!(snap.active_theme_id.as_deref(), Some("nordic-mist"));
        assert!(created.background.is_some());

        // Reopen from disk and confirm persistence & background bytes.
        let reopened = CustomThemeStore::open(dir.path());
        let snap2 = reopened.snapshot().unwrap();
        assert_eq!(snap2.active_theme_id.as_deref(), Some("nordic-mist"));
        let (bg_bytes, mime) = reopened.read_background("nordic-mist").unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(bg_bytes, sample_png_bytes());

        // Path traversal / unknown active ID refused.
        assert!(reopened.read_background("../etc/passwd").is_err());
        assert!(reopened.set_active(Some("missing-theme".into())).is_err());

        // Update removes background cleanly.
        let (updated, _) = reopened
            .update(
                "nordic-mist",
                UpdateThemeInput {
                    name: Some("Nordic Mist II".into()),
                    description: None,
                    prompt: None,
                    background_prompt: None,
                    light: None,
                    dark: None,
                    background_token: None,
                    remove_background: true,
                    preserve_manual_colors: false,
                },
            )
            .unwrap();
        assert_eq!(updated.name, "Nordic Mist II");
        assert!(updated.background.is_none());
        assert!(reopened.read_background("nordic-mist").is_err());

        // Delete active theme clears active_theme_id.
        let after_delete = reopened.delete("nordic-mist").unwrap();
        assert!(after_delete.themes.is_empty());
        assert_eq!(after_delete.active_theme_id, None);
    }

    #[tokio::test]
    async fn ut_pap_1262_generate_palette_with_scripted_client() {
        // CONFORMANCE: REQ-PAP-472 / UT-PAP-1262
        // COUNTEREXAMPLE: fenced JSON from an LLM fails to parse, or malformed
        // output is silently coerced into a broken theme.
        let fenced = r##"```json
{
  "name": "Forest Dusk",
  "description": "Deep moss greens with warm amber highlights.",
  "background_prompt": "Misty twilight pine forest silhouette",
  "light": {
    "workspace": "#eef2ec",
    "panel": "#f8faf6",
    "recessed": "#dfe7dc",
    "ink": "#1a241b",
    "secondary": "#3b4c3d",
    "muted": "#58685a",
    "accent": "#2d6a4f",
    "on_accent": "#ffffff",
    "line": "#c6d3c4"
  },
  "dark": {
    "workspace": "#0f1711",
    "panel": "#17231a",
    "recessed": "#111b14",
    "ink": "#edf3ee",
    "secondary": "#c6d5c8",
    "muted": "#9cb09f",
    "accent": "#74c69d",
    "on_accent": "#0c1f14",
    "line": "#2b3e30"
  }
}
```"##;
        let client = ScriptedClient::from_text(fenced);
        let draft = generate_palette_with_client(&client, "Forest Dusk", None, None)
            .await
            .unwrap();
        assert_eq!(draft.name, "Forest Dusk");
        assert!(verify_theme_tokens_contrast(&draft.light).is_ok());
        assert!(verify_theme_tokens_contrast(&draft.dark).is_ok());

        let bad_client = ScriptedClient::from_text("Not JSON at all");
        assert!(
            generate_palette_with_client(&bad_client, "Forest Dusk", None, None)
                .await
                .is_err()
        );
    }

    #[test]
    fn ut_pap_1267_independent_workspace_background_and_migration() {
        // CONFORMANCE: REQ-PAP-472 / UT-PAP-1267
        // COUNTEREXAMPLE: activating a built-in scheme (active_theme_id = None) or deleting
        // a theme drops workspace_background, or v1 active legacy background fails to migrate.
        let dir = tempfile::tempdir().unwrap();
        let store = CustomThemeStore::open(dir.path());

        let staged1 = store
            .stage_background(&sample_png_bytes(), BackgroundSource::Upload, None)
            .unwrap();
        let snap = store
            .set_workspace_background(&staged1.token, Some("Misty alpine ridge".into()))
            .unwrap();
        assert!(snap.workspace_background.is_some());
        assert_eq!(snap.workspace_background_prompt, "Misty alpine ridge");
        assert_eq!(snap.active_theme_id, None);
        let (bytes, mime) = store.read_workspace_background().unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(bytes, sample_png_bytes());

        // Switching custom theme on and back off preserves workspace_background.
        let light = normalize_and_repair_palette(
            &PaletteSeed {
                workspace: "#f0f4f8".into(),
                panel: "#ffffff".into(),
                ink: "#102030".into(),
                accent: "#165fa8".into(),
                ..Default::default()
            },
            false,
        )
        .unwrap();
        let dark = normalize_and_repair_palette(
            &PaletteSeed {
                workspace: "#101824".into(),
                panel: "#182434".into(),
                ink: "#edf2f8".into(),
                accent: "#6ec4ff".into(),
                ..Default::default()
            },
            true,
        )
        .unwrap();
        let (created, after_create) = store
            .create(CreateThemeInput {
                name: "Oceanic".into(),
                description: "".into(),
                prompt: "".into(),
                background_prompt: "".into(),
                light,
                dark,
                background_token: None,
                activate: true,
                preserve_manual_colors: true,
            })
            .unwrap();
        assert!(after_create.workspace_background.is_some());
        let after_builtin = store.set_active(None).unwrap();
        assert!(after_builtin.workspace_background.is_some());
        let after_delete = store.delete(&created.id).unwrap();
        assert!(after_delete.workspace_background.is_some());

        // Removing workspace background clears it cleanly across reopen.
        let cleared = store.remove_workspace_background().unwrap();
        assert!(cleared.workspace_background.is_none());
        assert!(store.read_workspace_background().is_err());
        let reopened = CustomThemeStore::open(dir.path());
        assert!(reopened.snapshot().unwrap().workspace_background.is_none());

        // Legacy v1 active theme with embedded background migrates to workspace_background on open.
        let legacy_dir = tempfile::tempdir().unwrap();
        let legacy_bg_dir = legacy_dir.path().join("custom-themes").join("backgrounds");
        fs::create_dir_all(&legacy_bg_dir).unwrap();
        atomic_write_owner_only(&legacy_bg_dir.join("legacy-bg.png"), &sample_png_bytes()).unwrap();
        let legacy_light = normalize_and_repair_palette(
            &PaletteSeed {
                workspace: "#eff3f8".into(),
                panel: "#ffffff".into(),
                ink: "#131a24".into(),
                accent: "#165fa8".into(),
                ..Default::default()
            },
            false,
        )
        .unwrap();
        let legacy_dark = normalize_and_repair_palette(
            &PaletteSeed {
                workspace: "#141923".into(),
                panel: "#1c2330".into(),
                ink: "#eef3fa".into(),
                accent: "#6ec4ff".into(),
                ..Default::default()
            },
            true,
        )
        .unwrap();
        let v1_json = serde_json::json!({
            "schema_version": 1,
            "active_theme_id": "legacy-one",
            "themes": [{
                "id": "legacy-one",
                "name": "Legacy One",
                "description": "",
                "prompt": "",
                "background_prompt": "Old mist",
                "light": legacy_light,
                "dark": legacy_dark,
                "background": {
                    "filename": "legacy-bg.png",
                    "media_type": "image/png",
                    "byte_len": sample_png_bytes().len(),
                    "source": "upload"
                },
                "created_at": 1,
                "updated_at": 1
            }]
        });
        atomic_write_owner_only(
            &legacy_dir.path().join("custom-themes").join("themes.json"),
            &serde_json::to_vec(&v1_json).unwrap(),
        )
        .unwrap();
        let migrated_store = CustomThemeStore::open(legacy_dir.path());
        let migrated_snap = migrated_store.snapshot().unwrap();
        assert_eq!(migrated_snap.schema_version, INDEX_SCHEMA_VERSION);
        assert!(migrated_snap.workspace_background.is_some());
        assert_eq!(migrated_snap.workspace_background_prompt, "Old mist");
        assert_eq!(
            migrated_store.read_workspace_background().unwrap().0,
            sample_png_bytes()
        );
    }

    #[test]
    fn ut_pap_1267_manual_palette_derivation_and_contrast_diagnostics() {
        // CONFORMANCE: REQ-PAP-472 / UT-PAP-1267
        // COUNTEREXAMPLE: manual color picks are silently shifted before save, low contrast
        // goes unreported by check_palette_contrast, or repair_theme_tokens leaves < 4.5:1.
        let manual_seed = PaletteSeed {
            workspace: "#e0e0e0".into(),
            panel: "#dcdcdc".into(),
            raised: Some("#d4d4d4".into()),
            recessed: Some("#cccccc".into()),
            ink: "#777777".into(), // Intentionally low contrast (~3.4:1 on #dcdcdc)
            secondary: Some("#888888".into()),
            muted: Some("#999999".into()),
            accent: "#f2c94c".into(),
            on_accent: Some("#ffffff".into()), // Low contrast on yellow accent
            line: Some("#bcbcbc".into()),
            info: Some("#2f80ed".into()),
            live: Some("#0f766e".into()),
            caution: Some("#a16207".into()),
            success: Some("#166534".into()),
        };
        let manual_tokens = derive_manual_palette(&manual_seed, false).unwrap();
        assert_eq!(manual_tokens.workspace, "#e0e0e0");
        assert_eq!(manual_tokens.panel, "#dcdcdc");
        assert_eq!(manual_tokens.ink, "#777777");
        assert_eq!(manual_tokens.accent, "#f2c94c");
        assert_eq!(manual_tokens.on_accent, "#ffffff");

        // Contrast diagnostics must flag low-contrast ink and on_accent pairs.
        let issues = check_palette_contrast(&manual_tokens, "light").unwrap();
        assert!(issues.iter().any(|i| i.pair.contains("ink")));
        assert!(issues.iter().any(|i| i.pair.contains("on_accent")));

        // Saving with preserve_manual_colors: true keeps exact picked hex values.
        let dark_valid = normalize_and_repair_palette(
            &PaletteSeed {
                workspace: "#12161f".into(),
                panel: "#1b2230".into(),
                ink: "#eef2f8".into(),
                accent: "#6ec4ff".into(),
                ..Default::default()
            },
            true,
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = CustomThemeStore::open(dir.path());
        let (saved, _) = store
            .create(CreateThemeInput {
                name: "Manual Exact".into(),
                description: "".into(),
                prompt: "".into(),
                background_prompt: "".into(),
                light: manual_tokens.clone(),
                dark: dark_valid,
                background_token: None,
                activate: false,
                preserve_manual_colors: true,
            })
            .unwrap();
        assert_eq!(saved.light.ink, "#777777");
        assert_eq!(saved.light.accent, "#f2c94c");

        // One-click repair restores all contrast requirements cleanly.
        let repaired = repair_theme_tokens(&saved.light, false).unwrap();
        assert!(check_palette_contrast(&repaired, "light")
            .unwrap()
            .is_empty());
        assert!(verify_theme_tokens_contrast(&repaired).is_ok());
    }
}
