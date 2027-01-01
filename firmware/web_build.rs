//! Build-time modular web UI assembler and conservative minifier.
//!
//! Assembles only the pump and CGM partials enabled by Cargo features,
//! strips comments and redundant indentation without risking JS ASI or regex
//! literals, and returns ready-to-gzip HTML.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy)]
pub struct WebFeatures {
    pub pump_dash: bool,
    pub pump_o5: bool,
    pub pump_ypso: bool,
    pub pump_medtrum: bool,
    pub pump_tandem: bool,
    pub pump_dana: bool,
    pub cgm_dexcom: bool,
    pub cgm_person: bool,
    pub cgm_air: bool,
    pub cgm_eversense: bool,
}

impl WebFeatures {
    pub fn from_cargo_env() -> Self {
        let has = |k: &str| env::var(k).is_ok();
        let pump_o5 = has("CARGO_FEATURE_PUMP_O5");
        let pump_dash = has("CARGO_FEATURE_PUMP_DASH") || pump_o5;
        let cgm_person = has("CARGO_FEATURE_CGM_PERSON");
        let cgm_dexcom = has("CARGO_FEATURE_CGM_DEXCOM") || cgm_person;
        Self {
            pump_dash,
            pump_o5,
            pump_ypso: has("CARGO_FEATURE_PUMP_YPSO"),
            pump_medtrum: has("CARGO_FEATURE_PUMP_MEDTRUM"),
            pump_tandem: has("CARGO_FEATURE_PUMP_TANDEM"),
            pump_dana: has("CARGO_FEATURE_PUMP_DANA"),
            cgm_dexcom,
            cgm_person,
            cgm_air: has("CARGO_FEATURE_CGM_AIR"),
            cgm_eversense: has("CARGO_FEATURE_CGM_EVERSENSE"),
        }
    }
}

const SOURCE_REL_PATHS: &[&str] = &[
    "common/base.css",
    "pages/panel.html",
    "pages/pump.html",
    "pages/settings.html",
    "pages/setup.html",
    "pumps/pod.html",
    "pumps/pod.js",
    "pumps/medtrum.css",
    "pumps/medtrum.html",
    "pumps/medtrum.js",
    "pumps/ypso.html",
    "pumps/ypso.js",
    "pumps/tandem.html",
    "pumps/tandem.js",
    "pumps/dana.html",
    "pumps/dana.js",
    "cgms/dexcom.html",
    "cgms/dexcom.js",
    "cgms/air.html",
    "cgms/air.js",
    "cgms/person.html",
    "cgms/person.js",
];

pub fn source_files(web_dir: &Path) -> Vec<PathBuf> {
    SOURCE_REL_PATHS
        .iter()
        .map(|rel| web_dir.join(rel))
        .collect()
}

fn read(web_dir: &Path, rel: &str) -> String {
    let p = web_dir.join(rel);
    fs::read_to_string(&p).unwrap_or_else(|e| panic!("failed to read {}: {e}", p.display()))
}

fn wrap_script(js: &str) -> String {
    format!("<script>\n{js}\n</script>\n")
}

pub fn assemble_page(web_dir: &Path, page: &str, f: &WebFeatures) -> String {
    let raw = match page {
        "setup" => read(web_dir, "pages/setup.html"),
        "settings" => {
            let base_css = read(web_dir, "common/base.css");
            read(web_dir, "pages/settings.html").replace("{{BASE_CSS}}", &base_css)
        }
        "pump" => assemble_pump(web_dir, f),
        "panel" => assemble_panel(web_dir, f),
        other => panic!("unknown web page '{other}'"),
    };
    assert!(
        !raw.contains("{{"),
        "unreplaced template placeholder in assembled page '{page}'"
    );
    minify_html(&raw)
}

fn assemble_pump(web_dir: &Path, f: &WebFeatures) -> String {
    let base_css = read(web_dir, "common/base.css");
    let extra_css = if f.pump_medtrum {
        read(web_dir, "pumps/medtrum.css")
    } else {
        String::new()
    };

    let mut buttons = String::new();
    let mut panels = String::new();
    let mut scripts = String::new();

    if f.pump_dash {
        buttons.push_str("<button type=\"button\" data-pump=\"pod-dash\">Omnipod DASH</button>\n");
    }
    if f.pump_o5 {
        buttons.push_str("<button type=\"button\" data-pump=\"pod-o5\">Omnipod 5</button>\n");
    }
    if f.pump_dash {
        panels.push_str(&read(web_dir, "pumps/pod.html"));
        scripts.push_str(&wrap_script(&read(web_dir, "pumps/pod.js")));
    }

    let fwbox = if f.pump_ypso {
        buttons.push_str("<button type=\"button\" data-pump=\"ypso\">YpsoPump</button>\n");
        panels.push_str(&read(web_dir, "pumps/ypso.html"));
        scripts.push_str(&wrap_script(&read(web_dir, "pumps/ypso.js")));
        concat!(
            "<div id=\"fwBox\" hidden>\n",
            "<div class=\"row\" style=\"margin-top:12px\">\n",
            "<div><label for=\"fwIn\">YpsoPump firmware</label><select id=\"fwIn\">\n",
            "<option value=\"0\">V05.02.03: encrypted, Control 1.4 (the validated pump)</option>\n",
            "<option value=\"1\">V35.01.00: encrypted, study firmware (_alt characteristics)</option>\n",
            "<option value=\"2\" selected>V65.00.06: OPN, clear text, Control 1.0 (rockit)</option>\n",
            "<option value=\"3\">V03.00.00: OPN, clear text, Control 1.1</option>\n",
            "<option value=\"4\">V02.00.00: baseline, no Control service</option>\n",
            "</select></div>\n",
            "<div style=\"flex:0\"><label style=\"display:flex;gap:8px;align-items:center;margin:12px 0 0;font-size:14px;color:var(--fg)\"><input type=\"checkbox\" id=\"fwFresh\"> as a new YpsoPump (new key, serial and history)</label></div>\n",
            "</div>\n",
            "<div class=\"actions\" style=\"margin-top:12px\">\n",
            "<button type=\"button\" class=\"primary\" id=\"fwApply\">Restart as this YpsoPump</button>\n",
            "</div>\n",
            "</div>\n"
        )
    } else {
        ""
    };

    if f.pump_medtrum {
        buttons.push_str("<button type=\"button\" data-pump=\"medtrum\">Medtrum patch</button>\n");
        panels.push_str(&read(web_dir, "pumps/medtrum.html"));
        scripts.push_str(&wrap_script(&read(web_dir, "pumps/medtrum.js")));
    }

    if f.pump_tandem {
        buttons.push_str("<button type=\"button\" data-pump=\"tandem\">Tandem pump</button>\n");
        panels.push_str(&read(web_dir, "pumps/tandem.html"));
        scripts.push_str(&wrap_script(&read(web_dir, "pumps/tandem.js")));
    }

    if f.pump_dana {
        buttons.push_str("<button type=\"button\" data-pump=\"dana\">Dana-i</button>\n");
        panels.push_str(&read(web_dir, "pumps/dana.html"));
        scripts.push_str(&wrap_script(&read(web_dir, "pumps/dana.js")));
    }

    read(web_dir, "pages/pump.html")
        .replace("{{BASE_CSS}}", &base_css)
        .replace("{{PUMP_EXTRA_CSS}}", &extra_css)
        .replace("{{PUMP_BUTTONS_HTML}}", &buttons)
        .replace("{{YPSO_FWBOX_HTML}}", fwbox)
        .replace("{{PUMP_PANELS_HTML}}", &panels)
        .replace("{{PUMP_SCRIPTS_JS}}", &scripts)
}

fn assemble_panel(web_dir: &Path, f: &WebFeatures) -> String {
    let base_css = read(web_dir, "common/base.css");

    let home_comms = if f.pump_dash {
        concat!(
            "<section class=\"card page-home\" aria-labelledby=\"h-comms\" id=\"commsCard\">\n",
            "<h2 id=\"h-comms\">Comms</h2>\n",
            "<table><tbody>\n",
            "<tr><th scope=\"row\">Message sequence</th><td id=\"msgSeq\">—</td></tr>\n",
            "<tr><th scope=\"row\">Command sequence</th><td id=\"cmdSeq\">—</td></tr>\n",
            "<tr><th scope=\"row\">Nonce sequence</th><td id=\"nonceSeq\">—</td></tr>\n",
            "<tr><th scope=\"row\">EAP-AKA sequence</th><td id=\"eapSeq\">—</td></tr>\n",
            "<tr><th scope=\"row\">Last programming sequence</th><td id=\"progSeq\">—</td></tr>\n",
            "</tbody></table>\n",
            "<div class=\"muted\" style=\"margin-top:8px\">The sequence counters of the simulated pod. Only a pod reports these: the YpsoPump shows its own counters on the Pump page, and the Medtrum base has none.</div>\n",
            "</section>\n"
        )
    } else {
        ""
    };

    let mut cgm_buttons = String::new();
    let (dex_html, dex_js, dex_dbg_html, dex_dbg_note) = if f.cgm_dexcom {
        cgm_buttons.push_str("<button type=\"button\" data-kind=\"6\">Dexcom G6</button>\n");
        cgm_buttons.push_str("<button type=\"button\" data-kind=\"7\">Dexcom G7</button>\n");
        (
            read(web_dir, "cgms/dexcom.html"),
            read(web_dir, "cgms/dexcom.js"),
            "<button id=\"cgmAdv\">Advertise now</button>\n<button id=\"cgmSend\">Send reading now</button>\n",
            "<span id=\"cgmDexDebugNote\"> Advertise now opens a one-minute window even if nothing is due. Send reading now makes a reading with a random glucose, 40 to 400, and offers it.</span>",
        )
    } else {
        (String::new(), String::new(), "", "")
    };

    let (air_html, air_js, air_replay_note) = if f.cgm_air {
        cgm_buttons.push_str("<button type=\"button\" data-kind=\"10\">CareSens Air</button>\n");
        (
            read(web_dir, "cgms/air.html"),
            read(web_dir, "cgms/air.js"),
            "<div class=\"muted\" id=\"airReplayNote\" hidden style=\"margin-bottom:8px\"><b>Not sent while this Air replays its recording.</b> The sensor sends the recording's raw values; the value above is what an app should show for them. The settings here only say when each record is due.</div>\n",
        )
    } else {
        (String::new(), String::from("const airSent=()=>null;\n"), "")
    };

    // The E3 has no page of its own: the kind button and the shared CGM card
    // are all the panel needs to start one.
    if f.cgm_eversense {
        cgm_buttons.push_str("<button type=\"button\" data-kind=\"12\">Eversense E3</button>\n");
    }

    let (person_btn, person_html, person_js) = if f.cgm_person {
        (
            "<button type=\"button\" data-mode=\"person\">Virtual person</button>\n",
            read(web_dir, "cgms/person.html"),
            read(web_dir, "cgms/person.js"),
        )
    } else {
        ("", String::new(), String::new())
    };

    read(web_dir, "pages/panel.html")
        .replace("{{BASE_CSS}}", &base_css)
        .replace("{{HOME_COMMS_HTML}}", home_comms)
        .replace("{{CGM_BUTTONS_HTML}}", &cgm_buttons)
        .replace("{{CGM_DEXCOM_HTML}}", &dex_html)
        .replace("{{CGM_AIR_HTML}}", &air_html)
        .replace("{{CGM_DEXCOM_DEBUG_HTML}}", dex_dbg_html)
        .replace("{{CGM_DEXCOM_DEBUG_NOTE_HTML}}", dex_dbg_note)
        .replace("{{CGM_AIR_REPLAY_NOTE_HTML}}", air_replay_note)
        .replace("{{CGM_PERSON_BTN_HTML}}", person_btn)
        .replace("{{CGM_PERSON_HTML}}", &person_html)
        .replace("{{CGM_AIR_JS}}", &air_js)
        .replace("{{CGM_DEXCOM_JS}}", &dex_js)
        .replace("{{CGM_PERSON_JS}}", &person_js)
}

fn strip_html_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 4..];
        if let Some(end) = after.find("-->") {
            rest = &after[end + 3..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn strip_block_comments_css(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        if let Some(end) = after.find("*/") {
            rest = &after[end + 2..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn collapse_ws_lines(input: &str, collapse_inner_spaces: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for line in input.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        if collapse_inner_spaces {
            let mut prev_space = false;
            for ch in trimmed.chars() {
                if ch == ' ' || ch == '\t' {
                    if !prev_space {
                        out.push(' ');
                        prev_space = true;
                    }
                } else {
                    out.push(ch);
                    prev_space = false;
                }
            }
        } else {
            out.push_str(trimmed);
        }
    }
    out
}

/// Strip `/* ... */` block comments outside quotes/template literals and
/// full-line `//` comments, keeping newlines intact for JS ASI safety.
fn minify_js(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut quote: u8 = 0;

    while i < bytes.len() {
        let b = bytes[i];
        if quote != 0 {
            out.push(b);
            if b == b'\\' && i + 1 < bytes.len() {
                i += 1;
                out.push(bytes[i]);
            } else if b == quote {
                quote = 0;
            }
            i += 1;
            continue;
        }
        if b == b'\'' || b == b'"' || b == b'`' {
            quote = b;
            out.push(b);
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    out.push(b'\n');
                }
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        out.push(b);
        i += 1;
    }

    let text = String::from_utf8(out).expect("JS stayed valid UTF-8");
    let mut cleaned = String::with_capacity(text.len());
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        if !cleaned.is_empty() {
            cleaned.push('\n');
        }
        cleaned.push_str(trimmed);
    }
    cleaned
}

fn find_tag_ci(haystack: &str, needle_lower: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle_lower.as_bytes();
    h.windows(n.len()).position(|w| w.eq_ignore_ascii_case(n))
}

pub fn minify_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while !rest.is_empty() {
        let next_style = find_tag_ci(rest, "<style>");
        let next_script = find_tag_ci(rest, "<script>");
        let next = match (next_style, next_script) {
            (Some(a), Some(b)) if a < b => Some((a, "style")),
            (Some(_), Some(b)) => Some((b, "script")),
            (Some(a), None) => Some((a, "style")),
            (None, Some(b)) => Some((b, "script")),
            (None, None) => None,
        };

        let Some((pos, kind)) = next else {
            let chunk = collapse_ws_lines(&strip_html_comments(rest), false);
            if !chunk.is_empty() {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&chunk);
            }
            break;
        };

        let before = collapse_ws_lines(&strip_html_comments(&rest[..pos]), false);
        if !before.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&before);
        }

        let (open_tag, close_tag) = if kind == "style" {
            ("<style>", "</style>")
        } else {
            ("<script>", "</script>")
        };
        let after_open = &rest[pos + open_tag.len()..];
        let Some(end_rel) = find_tag_ci(after_open, close_tag) else {
            panic!("unclosed {open_tag} tag");
        };
        let body = &after_open[..end_rel];
        let minified = if kind == "style" {
            collapse_ws_lines(&strip_block_comments_css(body), true)
        } else {
            minify_js(body)
        };
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(open_tag);
        if !minified.is_empty() {
            out.push('\n');
            out.push_str(&minified);
            out.push('\n');
        }
        out.push_str(close_tag);
        rest = &after_open[end_rel + close_tag.len()..];
    }

    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn web_dir() -> PathBuf {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("web");
        if p.is_dir() {
            p
        } else {
            PathBuf::from("firmware/web")
        }
    }

    const ALL_S3: WebFeatures = WebFeatures {
        pump_dash: true,
        pump_o5: true,
        pump_ypso: true,
        pump_medtrum: true,
        pump_tandem: true,
        pump_dana: true,
        cgm_dexcom: true,
        cgm_person: true,
        cgm_air: true,
        cgm_eversense: true,
    };

    const OMNIPOD_DEXCOM: WebFeatures = WebFeatures {
        pump_dash: true,
        pump_o5: true,
        pump_ypso: false,
        pump_medtrum: false,
        pump_tandem: false,
        pump_dana: false,
        cgm_dexcom: true,
        cgm_person: true,
        cgm_air: false,
        cgm_eversense: true,
    };

    const DANA_DEXCOM: WebFeatures = WebFeatures {
        pump_dash: false,
        pump_o5: false,
        pump_ypso: false,
        pump_medtrum: false,
        pump_tandem: false,
        pump_dana: true,
        cgm_dexcom: true,
        cgm_person: true,
        cgm_air: false,
        cgm_eversense: true,
    };

    const MEDTRUM_AIR: WebFeatures = WebFeatures {
        pump_dash: false,
        pump_o5: false,
        pump_ypso: false,
        pump_medtrum: true,
        pump_tandem: false,
        pump_dana: false,
        cgm_dexcom: false,
        cgm_person: false,
        cgm_air: true,
        cgm_eversense: true,
    };

    const TANDEM_DEXCOM: WebFeatures = WebFeatures {
        pump_dash: false,
        pump_o5: false,
        pump_ypso: false,
        pump_medtrum: false,
        pump_tandem: true,
        pump_dana: false,
        cgm_dexcom: true,
        cgm_person: true,
        cgm_air: false,
        cgm_eversense: true,
    };

    const CGM_ONLY: WebFeatures = WebFeatures {
        pump_dash: false,
        pump_o5: false,
        pump_ypso: false,
        pump_medtrum: false,
        pump_tandem: false,
        pump_dana: false,
        cgm_dexcom: true,
        cgm_person: true,
        cgm_air: true,
        cgm_eversense: true,
    };

    #[test]
    fn all_presets_assemble_cleanly() {
        let dir = web_dir();
        let presets = [
            ("all_s3", ALL_S3),
            ("omnipod_dexcom", OMNIPOD_DEXCOM),
            ("dana_dexcom", DANA_DEXCOM),
            ("medtrum_air", MEDTRUM_AIR),
            ("tandem_dexcom", TANDEM_DEXCOM),
            ("cgm_only", CGM_ONLY),
        ];
        for (name, f) in presets {
            for page in ["panel", "pump", "settings", "setup"] {
                let html = assemble_page(&dir, page, &f);
                assert!(!html.contains("{{"), "{name}/{page} has placeholder");
                assert!(html.contains("</html>"), "{name}/{page} truncated");
                if page == "pump" {
                    assert!(
                        html.contains("data-pump=\"none\""),
                        "{name}/pump missing No pump button"
                    );
                    assert!(
                        html.contains("id=\"nonePanel\""),
                        "{name}/pump missing nonePanel"
                    );
                    assert!(
                        html.contains("id=\"devSettingsCard\""),
                        "{name}/pump missing devSettingsCard"
                    );
                    assert!(
                        html.contains("/device/settings"),
                        "{name}/pump missing /device/settings"
                    );
                }
            }
        }
    }

    #[test]
    fn dana_dexcom_excludes_unused_partials() {
        let dir = web_dir();
        let pump = assemble_page(&dir, "pump", &DANA_DEXCOM);
        assert!(pump.contains("id=\"danaPanel\""));
        assert!(pump.contains("ddesyncMin"));
        assert!(!pump.contains("id=\"podPanel\""));
        assert!(!pump.contains("id=\"medtrumPanel\""));
        assert!(!pump.contains("qrGrid"));
        assert!(!pump.contains("id=\"tandemPanel\""));
        assert!(!pump.contains("id=\"ypsoPanel\""));
        assert!(!pump.contains("id=\"fwBox\""));

        let panel = assemble_page(&dir, "panel", &DANA_DEXCOM);
        assert!(panel.contains("id=\"g6Box\""));
        assert!(panel.contains("id=\"modePerson\""));
        assert!(panel.contains("const airSent=()=>null;"));
        assert!(!panel.contains("id=\"commsCard\""));
        assert!(!panel.contains("id=\"airBox\""));
        assert!(!panel.contains("dataMatrix26"));
    }

    #[test]
    fn medtrum_air_includes_qr_and_excludes_dexcom_and_person() {
        let dir = web_dir();
        let pump = assemble_page(&dir, "pump", &MEDTRUM_AIR);
        assert!(pump.contains("id=\"medtrumPanel\""));
        assert!(pump.contains("qrGrid"));
        assert!(pump.contains(".qr svg"));
        assert!(!pump.contains("id=\"danaPanel\""));

        let panel = assemble_page(&dir, "panel", &MEDTRUM_AIR);
        assert!(panel.contains("id=\"airBox\""));
        assert!(panel.contains("dataMatrix26"));
        assert!(!panel.contains("id=\"g6Box\""));
        assert!(!panel.contains("id=\"modePerson\""));
    }

    #[test]
    fn minifier_preserves_regex_urls_and_strips_comments() {
        let input = r#"
<!-- html comment -->
<div>  hello  </div>
<style>
  /* css comment */
  .a {   color:  red;  }
</style>
<script>
  /* block
     comment */
  // full line comment
  const url = "http://example.com/*keep*/";
  const rx = /^(\d+) mg\/dL$/;
  const x = 1
  const y = 2
</script>
"#;
        let out = minify_html(input);
        assert!(!out.contains("html comment"));
        assert!(!out.contains("css comment"));
        assert!(!out.contains("block"));
        assert!(!out.contains("full line comment"));
        assert!(out.contains("http://example.com/*keep*/"));
        assert!(out.contains("/^(\\d+) mg\\/dL$/"));
        assert!(out.contains("const x = 1\nconst y = 2"));
    }
}
