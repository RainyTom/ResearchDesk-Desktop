//! Versioned evidence markers survive moves without embedding local paths or verification authority.
use crate::{DeskError, EvidenceId, FileRef, RelPath, Result, Revision, RunId};
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, CONTROLS};
use serde::{Deserialize, Serialize};
use std::fmt::Write;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "[u16; 4]")]
pub struct Rect10000(pub [u16; 4]);
impl TryFrom<[u16; 4]> for Rect10000 {
    type Error = DeskError;
    fn try_from(r: [u16; 4]) -> Result<Self> {
        if r[2] > 10000 || r[3] > 10000 || r[2] <= r[0] || r[3] <= r[1] {
            return Err(invalid());
        }
        Ok(Self(r))
    }
}
#[derive(Deserialize)]
struct RawSpan {
    start: u32,
    end: u32,
}
impl TryFrom<RawSpan> for LineSpan {
    type Error = DeskError;
    fn try_from(s: RawSpan) -> Result<Self> {
        if s.start == 0 || s.end < s.start {
            return Err(invalid());
        }
        Ok(Self {
            start: s.start,
            end: s.end,
        })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "RawSpan")]
pub struct LineSpan {
    pub start: u32,
    pub end: u32,
}
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Stream {
    Stdout,
    Stderr,
    Artifact(RelPath),
}
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Source {
    Pdf {
        sha: Revision,
        #[serde(deserialize_with = "page_number")]
        page: u32,
        boxes: Vec<Rect10000>,
    },
    Text {
        file: FileRef,
        sha: Revision,
        lines: LineSpan,
    },
    Run {
        id: RunId,
        stream: Stream,
        sha: Revision,
        lines: LineSpan,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evidence {
    pub id: EvidenceId,
    pub source: Source,
    pub excerpt: String,
    pub verified: bool,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PortableAnchor {
    Pdf {
        #[serde(deserialize_with = "safe_key")]
        key: String,
        sha: Revision,
        #[serde(deserialize_with = "page_number")]
        page: u32,
        #[serde(deserialize_with = "marker_boxes")]
        boxes: Vec<Rect10000>,
    },
    Text {
        #[serde(deserialize_with = "safe_name")]
        name: String,
        sha: Revision,
        lines: LineSpan,
    },
    Run {
        id: RunId,
        stream: Stream,
        sha: Revision,
        lines: LineSpan,
    },
}

const ESCAPE: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'%')
    .add(b'<')
    .add(b'>')
    .add(b'=')
    .add(b'-')
    .add(b'\\')
    .add(b'/')
    .add(b'"')
    .add(b':')
    .add(b'`');
fn escape(value: &str) -> String {
    utf8_percent_encode(value, ESCAPE).to_string()
}
fn invalid() -> DeskError {
    DeskError::Invalid(
        crate::tr!(
            "Damaged or unsupported citation marker. Relink the source.",
            "出处标记损坏或版本不支持，请重新关联原件"
        )
        .into(),
    )
}
fn decode(value: &str) -> Result<String> {
    let text = percent_decode_str(value)
        .decode_utf8()
        .map_err(|_| invalid())?;
    if text.is_empty() || text.chars().any(char::is_control) || escape(&text) != value {
        return Err(invalid());
    }
    Ok(text.into_owned())
}

fn page_number<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<u32, D::Error> {
    Ok(std::num::NonZeroU32::deserialize(d)?.get())
}
fn marker_boxes<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Vec<Rect10000>, D::Error> {
    let boxes = Vec::<Rect10000>::deserialize(d)?;
    if boxes.is_empty() {
        return Err(serde::de::Error::custom(invalid()));
    }
    Ok(boxes)
}
fn valid_key(key: &str) -> Result<()> {
    if key.is_empty()
        || key.contains(['/', '\\'])
        || key.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(invalid());
    }
    Ok(())
}
fn valid_name(name: &str) -> Result<()> {
    if name.contains(['/', '\\']) {
        return Err(invalid());
    }
    RelPath::new(name).map(|_| ())
}
fn safe_key<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    let key = String::deserialize(d)?;
    valid_key(&key).map_err(serde::de::Error::custom)?;
    Ok(key)
}
fn safe_name<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    let name = String::deserialize(d)?;
    valid_name(&name).map_err(serde::de::Error::custom)?;
    Ok(name)
}

/// Render the marker or a visible diagnostic without any private input.
pub fn encode_marker(anchor: &PortableAnchor) -> String {
    try_encode_marker(anchor).unwrap_or_else(|e| e.to_string())
}

/// Encode a single canonical Markdown comment after validating all externally supplied fields.
pub fn try_encode_marker(anchor: &PortableAnchor) -> Result<String> {
    match anchor {
        PortableAnchor::Pdf {
            key, page, boxes, ..
        } => {
            valid_key(key)?;
            if *page == 0 || boxes.is_empty() {
                return Err(invalid());
            }
            for b in boxes {
                Rect10000::try_from(b.0)?;
            }
        }
        PortableAnchor::Text { name, lines, .. } => {
            valid_name(name)?;
            LineSpan::try_from(RawSpan {
                start: lines.start,
                end: lines.end,
            })?;
        }
        PortableAnchor::Run { lines, .. } => {
            LineSpan::try_from(RawSpan {
                start: lines.start,
                end: lines.end,
            })?;
        }
    }
    let mut s = String::from("<!-- rd:v1 ");
    match anchor {
        PortableAnchor::Pdf {
            key,
            sha,
            page,
            boxes,
        } => {
            let _ = write!(s, "pdf key={} sha={sha} page={page} boxes=", escape(key));
            for (i, Rect10000([a, b, c, d])) in boxes.iter().enumerate() {
                if i > 0 {
                    s.push(';');
                }
                let _ = write!(s, "{a},{b},{c},{d}");
            }
        }
        PortableAnchor::Text { name, sha, lines } => {
            let _ = write!(
                s,
                "text name={} sha={sha} lines={}:{}",
                escape(name),
                lines.start,
                lines.end
            );
        }
        PortableAnchor::Run {
            id,
            stream,
            sha,
            lines,
        } => {
            let stream = match stream {
                Stream::Stdout => "stdout".to_owned(),
                Stream::Stderr => "stderr".to_owned(),
                Stream::Artifact(file) => {
                    format!("artifact:{}", escape(&file.to_string().replace('\\', "/")))
                }
            };
            let _ = write!(
                s,
                "run id={id} stream={stream} sha={sha} lines={}:{}",
                lines.start, lines.end
            );
        }
    }
    s.push_str(" -->");
    Ok(s)
}
fn value<'a>(pair: &'a str, name: &str) -> Result<&'a str> {
    pair.strip_prefix(name)
        .filter(|s| !s.is_empty())
        .ok_or_else(invalid)
}
fn lines(s: &str) -> Result<LineSpan> {
    let (lo, hi) = value(s, "lines=")?.split_once(':').ok_or_else(invalid)?;
    let start = lo.parse().map_err(|_| invalid())?;
    let end = hi.parse().map_err(|_| invalid())?;
    LineSpan::try_from(RawSpan { start, end })
}
fn rect(s: &str) -> Result<Rect10000> {
    let mut r = [0u16; 4];
    let mut coords = s.split(',');
    for item in &mut r {
        *item = coords
            .next()
            .ok_or_else(invalid)?
            .parse()
            .map_err(|_| invalid())?;
    }
    if coords.next().is_some() {
        return Err(invalid());
    }
    Rect10000::try_from(r)
}
/// Decode only an entire v1 marker, with one-based pages and inclusive line ranges.
pub fn parse_marker(text: &str) -> Result<PortableAnchor> {
    let s = text.trim();
    let payload = s
        .strip_prefix("<!-- rd:v1 ")
        .and_then(|s| s.strip_suffix(" -->"))
        .or_else(|| s.strip_prefix("% rd:v1 "))
        .ok_or_else(invalid)?;
    if payload.contains("--") || payload.contains(['\n', '\r']) {
        return Err(invalid());
    }
    let fields = payload.split(' ').collect::<Vec<_>>();
    match fields.as_slice() {
        ["pdf", k, h, p, b] => {
            let key = decode(value(k, "key=")?)?;
            valid_key(&key)?;
            let page = value(p, "page=")?.parse().map_err(|_| invalid())?;
            if page == 0 {
                return Err(invalid());
            }
            let boxes = value(b, "boxes=")?
                .split(';')
                .map(rect)
                .collect::<Result<_>>()?;
            Ok(PortableAnchor::Pdf {
                key,
                sha: value(h, "sha=")?.parse()?,
                page,
                boxes,
            })
        }
        ["text", n, h, l] => {
            let name = decode(value(n, "name=")?)?;
            valid_name(&name)?;
            Ok(PortableAnchor::Text {
                name,
                sha: value(h, "sha=")?.parse()?,
                lines: lines(l)?,
            })
        }
        ["run", i, st, h, l] => {
            let stream = match value(st, "stream=")? {
                "stdout" => Stream::Stdout,
                "stderr" => Stream::Stderr,
                other => Stream::Artifact(RelPath::new(decode(value(other, "artifact:")?)?)?),
            };
            Ok(PortableAnchor::Run {
                id: value(i, "id=")?.parse()?,
                stream,
                sha: value(h, "sha=")?.parse()?,
                lines: lines(l)?,
            })
        }
        _ => Err(invalid()),
    }
}
