//! A small allowlist of presentation tags. The result is a Minecraft text
//! component. Placeholders are expanded after parsing, so values stay text.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn color(s: &str) -> Result<u32> {
    if !s.starts_with('#') {
        return Ok(match s.to_ascii_lowercase().as_str() {
            "black" => 0x000000,
            "white" => 0xffffff,
            "red" => 0xff5555,
            "green" => 0x55ff55,
            "blue" => 0x5555ff,
            "yellow" => 0xffff55,
            "gold" => 0xffaa00,
            "aqua" => 0x55ffff,
            "gray" | "grey" => 0xaaaaaa,
            "light_purple" => 0xff55ff,
            "dark_purple" => 0xaa00aa,
            "dark_blue" => 0x0000aa,
            "dark_green" => 0x00aa00,
            "dark_aqua" => 0x00aaaa,
            "dark_red" => 0xaa0000,
            "dark_gray" => 0x555555,
            "pink" => 0xffc0cb,
            "orange" => 0xffa500,
            _ => bail!("unknown MOTD color"),
        });
    }
    let hex = s.strip_prefix('#').context("expected #RRGGBB")?;
    ensure!(
        hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid RGB color"
    );
    Ok(u32::from_str_radix(hex, 16)?)
}
fn attributes(mut input: &str) -> Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    while !input.trim().is_empty() {
        let (name, rest) = input
            .trim_start()
            .split_once('=')
            .context("expected attribute=value")?;
        let rest = rest.trim_start();
        let (value, tail) = if rest.starts_with(['\'', '"']) {
            rest[1..]
                .split_once(rest.as_bytes()[0] as char)
                .context("unterminated attribute")?
        } else {
            rest.split_once(char::is_whitespace).unwrap_or((rest, ""))
        };
        ensure!(
            out.insert(name.trim().to_ascii_lowercase(), value.to_owned())
                .is_none(),
            "duplicate attribute"
        );
        input = tail;
    }
    Ok(out)
}
fn style(tag: &str, attrs: &str) -> Result<Value> {
    let mut v = json!({"text":""});
    let mut a = attributes(attrs)?;
    match tag {
        "b" | "strong" => v["bold"] = json!(true),
        "i" | "em" => v["italic"] = json!(true),
        "u" => v["underlined"] = json!(true),
        "s" | "del" | "strike" => v["strikethrough"] = json!(true),
        "obfuscated" => v["obfuscated"] = json!(true),
        "span" | "font" | "color" => {
            if let Some(c) = a.remove("color").or_else(|| a.remove("")) {
                v["color"] = json!(format!("#{:06x}", color(&c)?));
            } else {
                ensure!(tag == "span", "missing color");
            }
            if let Some(css) = a.remove("style") {
                for item in css.split(';').map(str::trim).filter(|s| !s.is_empty()) {
                    let (key, value) = item.split_once(':').context("invalid MOTD style")?;
                    match (key.trim(), value.trim()) {
                        ("color", c) => v["color"] = json!(format!("#{:06x}", color(c)?)),
                        ("font-weight", "bold" | "700") => v["bold"] = json!(true),
                        ("font-style", "italic") => v["italic"] = json!(true),
                        ("text-decoration", decorations) => {
                            for effect in decorations.split_whitespace() {
                                match effect {
                                    "underline" => v["underlined"] = json!(true),
                                    "line-through" => v["strikethrough"] = json!(true),
                                    _ => bail!("unsupported text decoration"),
                                }
                            }
                        }
                        _ => bail!("unsupported MOTD style"),
                    }
                }
            }
        }
        "gradient" => {
            let stops = if let Some(colors) = a.remove("colors") {
                colors
                    .split(',')
                    .map(|s| s.trim().to_owned())
                    .collect::<Vec<_>>()
            } else {
                vec![
                    a.remove("from").context("missing from")?,
                    a.remove("to").context("missing to")?,
                ]
            };
            ensure!((2..=8).contains(&stops.len()), "expected 2–8 colors");
            for c in &stops {
                color(c)?;
            }
            v["gradient"] = json!(stops);
        }
        _ => bail!("unsupported MOTD tag {tag}"),
    }
    ensure!(a.is_empty(), "unsupported attribute on {tag}");
    Ok(v)
}
fn append(parent: &mut Value, child: Value) {
    if !parent["extra"].is_array() {
        parent["extra"] = json!([])
    }
    parent["extra"].as_array_mut().unwrap().push(child);
}
pub fn parse(mut source: &str) -> Result<Value> {
    ensure!(source.len() <= 8192, "MOTD markup too large");
    let mut stack = vec![(String::new(), json!({"text":""}))];
    while !source.is_empty() {
        let parent = &mut stack.last_mut().unwrap().1;
        if let Some(rest) = source.strip_prefix('<') {
            let (tag, tail) = rest.split_once('>').context("unterminated MOTD tag")?;
            source = tail;
            let tag = tag.trim();
            if let Some(close) = tag.strip_prefix('/') {
                ensure!(
                    stack.len() > 1 && stack.last().unwrap().0.eq_ignore_ascii_case(close.trim()),
                    "mismatched closing tag"
                );
                let (_, child) = stack.pop().unwrap();
                append(&mut stack.last_mut().unwrap().1, child);
            } else if tag.trim_end_matches('/').trim().eq_ignore_ascii_case("br") {
                append(parent, json!({"text":"\n"}));
            } else {
                let split = tag
                    .find(|c: char| c.is_whitespace() || c == '=')
                    .unwrap_or(tag.len());
                let name = tag[..split].to_ascii_lowercase();
                ensure!(stack.len() < 17, "MOTD nesting too deep");
                let value = style(&name, &tag[split..])?;
                stack.push((name, value));
            }
        } else {
            let i = source.find('<').unwrap_or(source.len());
            let text = source[..i]
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&quot;", "\"")
                .replace("&apos;", "'")
                .replace("&amp;", "&");
            append(parent, json!({"text":text}));
            source = &source[i..];
        }
    }
    ensure!(stack.len() == 1, "unclosed MOTD tag");
    Ok(stack.pop().unwrap().1)
}
fn length(v: &Value) -> usize {
    v["text"].as_str().unwrap_or("").chars().count()
        + v["extra"]
            .as_array()
            .map_or(0, |a| a.iter().map(length).sum())
}
fn rgb(stops: &[u32], index: usize, last: usize) -> u32 {
    let scaled = index * (stops.len() - 1);
    let segment = (scaled / last).min(stops.len() - 2);
    let fraction = (scaled - segment * last) as i64;
    let mut out = 0;
    for shift in [16, 8, 0] {
        let a = ((stops[segment] >> shift) & 255) as i64;
        let b = ((stops[segment + 1] >> shift) & 255) as i64;
        out |= ((a + (b - a) * fraction / last as i64) as u32) << shift;
    }
    out
}
fn paint(v: &mut Value, stops: &[u32], last: usize, index: &mut usize) {
    let Some(m) = v.as_object_mut() else { return };
    if m.contains_key("color") {
        *index += length(v);
        return;
    }
    let mut parts = Vec::new();
    if let Some(Value::String(text)) = m.insert("text".into(), json!("")) {
        for ch in text.chars() {
            let rgb = rgb(stops, *index, last);
            parts.push(json!({"text":ch.to_string(),"color":format!("#{rgb:06x}")}));
            *index += 1;
        }
    }
    if let Some(Value::Array(children)) = m.remove("extra") {
        for mut child in children {
            paint(&mut child, stops, last, index);
            parts.push(child)
        }
    }
    if !parts.is_empty() {
        m.insert("extra".into(), Value::Array(parts));
    }
}
pub fn expand(v: &mut Value, values: &[(&str, String)]) {
    match v {
        Value::String(s) => {
            for (key, value) in values {
                *s = s.replace(key, value)
            }
        }
        Value::Array(a) => {
            for item in a {
                expand(item, values)
            }
        }
        Value::Object(m) => {
            for item in m.values_mut() {
                expand(item, values)
            }
            if let Some(Value::Array(colors)) = m.remove("gradient") {
                let stops: Vec<_> = colors
                    .iter()
                    .filter_map(|c| color(c.as_str()?).ok())
                    .collect();
                if (2..=8).contains(&stops.len()) {
                    let last = length(v).saturating_sub(1).max(1);
                    paint(v, &stops, last, &mut 0);
                }
            }
        }
        _ => (),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gradient_spans_styles_and_expanded_text() {
        let mut v=parse("<gradient colors='#ff0000,#00ff00,#0000ff'><b>甲</b>{x}<i>乙</i></gradient><br/><color=#abcdef>&lt;ok&gt;</color>").unwrap();
        expand(&mut v, &[("{x}", "中".into())]);
        let parts = &v["extra"][0]["extra"];
        assert_eq!(parts[0]["bold"], true);
        assert_eq!(parts[0]["extra"][0]["extra"][0]["color"], "#ff0000");
        assert_eq!(parts[1]["extra"][0]["color"], "#00ff00");
        assert_eq!(parts[2]["extra"][0]["extra"][0]["color"], "#0000ff");
        assert_eq!(v["extra"][1]["text"], "\n");
        assert_eq!(v["extra"][2]["extra"][0]["text"], "<ok>");
    }
    #[test]
    fn span_styles_are_converted_to_native_fields() {
        let v=parse("<span style='color: gold; font-weight: bold; text-decoration: underline line-through'>A</span>").unwrap();
        let span = &v["extra"][0];
        assert_eq!(span["color"], "#ffaa00");
        assert_eq!(span["bold"], true);
        assert_eq!(span["underlined"], true);
        assert_eq!(span["strikethrough"], true);
    }
    #[test]
    fn invalid_markup_is_rejected() {
        for text in [
            "<script>x</script>",
            "<b>",
            "<b></i>",
            "<span style='background:url(x)'>x</span>",
            "<u onclick='x'>x</u>",
        ] {
            assert!(parse(text).is_err())
        }
    }
}
