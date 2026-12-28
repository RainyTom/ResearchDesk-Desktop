//! Only typed counters leave the response; no header text is retained.
use rd_core::{LimitUnit, ProviderKind, RateWindow};
use reqwest::header::HeaderMap;

pub(super) fn windows(
    headers: &HeaderMap,
    kind: ProviderKind,
    authenticated: bool,
    now: u64,
) -> Vec<RateWindow> {
    use LimitUnit::*;
    if !authenticated {
        return Vec::new();
    }
    // https://developers.openai.com/api/docs/guides/rate-limits
    // https://platform.claude.com/docs/en/api/rate-limits
    let fields: &[(LimitUnit, &str, &str, &str)] = match kind {
        ProviderKind::OpenAiChat => &[
            (
                Requests,
                "x-ratelimit-limit-requests",
                "x-ratelimit-remaining-requests",
                "x-ratelimit-reset-requests",
            ),
            (
                Tokens,
                "x-ratelimit-limit-tokens",
                "x-ratelimit-remaining-tokens",
                "x-ratelimit-reset-tokens",
            ),
        ],
        ProviderKind::AnthropicMessages => &[
            (
                Requests,
                "anthropic-ratelimit-requests-limit",
                "anthropic-ratelimit-requests-remaining",
                "anthropic-ratelimit-requests-reset",
            ),
            (
                Tokens,
                "anthropic-ratelimit-tokens-limit",
                "anthropic-ratelimit-tokens-remaining",
                "anthropic-ratelimit-tokens-reset",
            ),
            (
                InputTokens,
                "anthropic-ratelimit-input-tokens-limit",
                "anthropic-ratelimit-input-tokens-remaining",
                "anthropic-ratelimit-input-tokens-reset",
            ),
            (
                OutputTokens,
                "anthropic-ratelimit-output-tokens-limit",
                "anthropic-ratelimit-output-tokens-remaining",
                "anthropic-ratelimit-output-tokens-reset",
            ),
        ],
        _ => return Vec::new(),
    };
    fields
        .iter()
        .filter_map(|&(unit, max, left, reset)| {
            let limit = unsigned(field(headers, max)?)?;
            let remaining = unsigned(field(headers, left)?)?;
            if limit == 0 || limit >= 1 << 53 || remaining > limit {
                return None;
            }
            let resets_at = field(headers, reset).and_then(|raw| {
                let at = if raw.bytes().all(|b| b.is_ascii_digit()) {
                    // Only unambiguous epoch seconds or milliseconds, not a guessed duration.
                    match raw.len() {
                        10 => unsigned(raw)?,
                        13 => unsigned(raw)?.div_ceil(1000),
                        _ => return None,
                    }
                } else if kind == ProviderKind::AnthropicMessages {
                    utc_seconds(raw)?
                } else {
                    now.checked_add(delay_seconds(raw)?)?
                };
                (now > 0 && at.checked_sub(now)? <= 366 * 86400).then_some(at)
            });
            Some(RateWindow {
                unit,
                remaining,
                limit,
                minutes: None,
                resets_at,
            })
        })
        .collect()
}

fn field<'a>(headers: &'a HeaderMap, key: &str) -> Option<&'a str> {
    let values = headers.get_all(key);
    let mut values = values.iter();
    let text = values.next()?.to_str().ok()?;
    (values.next().is_none() && text.len() <= 40).then_some(text)
}

fn unsigned(text: &str) -> Option<u64> {
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

// Durations use descending units (e.g. 6m0s or 1.25s). Round partial seconds up once.
fn delay_seconds(mut text: &str) -> Option<u64> {
    let mut millis = 0u64;
    let mut previous = u64::MAX;
    while !text.is_empty() {
        let end = text.find(|c: char| !c.is_ascii_digit() && c != '.')?;
        let (number, suffix) = text.split_at(end);
        let (unit, scale) = [
            ("ms", 1),
            ("s", 1000),
            ("m", 60000),
            ("h", 3600000),
            ("d", 86400000),
        ]
        .into_iter()
        .find(|(unit, _)| suffix.starts_with(unit))?;
        if scale >= previous {
            return None;
        }
        previous = scale;
        text = &suffix[unit.len()..];
        let (whole, fraction) = match number.split_once('.') {
            Some((whole, frac)) if unit == "s" && text.is_empty() && frac.len() <= 3 => {
                (whole, unsigned(frac)? * 10u64.pow(3 - frac.len() as u32))
            }
            Some(_) => return None,
            None => (number, 0),
        };
        millis = millis
            .checked_add(unsigned(whole)?.checked_mul(scale)?)?
            .checked_add(fraction)?;
    }
    (previous != u64::MAX).then(|| millis.div_ceil(1000))
}

// Anthropic reports RFC 3339 UTC. Leave unsupported offsets and invalid dates unknown.
fn utc_seconds(text: &str) -> Option<u64> {
    let text = text
        .strip_suffix('Z')
        .or_else(|| text.strip_suffix("+00:00"))?;
    let (time, extra) = match text.split_once('.') {
        Some((time, frac)) if frac.len() <= 9 => (time, u64::from(unsigned(frac)? != 0)),
        Some(_) => return None,
        None => (text, 0),
    };
    if !matches!(
        time.as_bytes(),
        [
            _,
            _,
            _,
            _,
            b'-',
            _,
            _,
            b'-',
            _,
            _,
            b'T',
            _,
            _,
            b':',
            _,
            _,
            b':',
            _,
            _
        ]
    ) {
        return None;
    }
    let year = unsigned(&time[..4])?;
    let month = unsigned(&time[5..7])?;
    let day = unsigned(&time[8..10])?;
    let hour = unsigned(&time[11..13])?;
    let minute = unsigned(&time[14..16])?;
    let second = unsigned(&time[17..])?;
    if year < 1970 || !(1..=12).contains(&month) || hour >= 24 || minute >= 60 || second >= 60 {
        return None;
    }
    let leaps = |y: u64| y / 4 - y / 100 + y / 400;
    let feb = 28 + leaps(year) - leaps(year - 1);
    let months = [31, feb, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let index = month as usize - 1;
    if day == 0 || day > months[index] {
        return None;
    }
    let days = 365 * (year - 1970) + leaps(year - 1) - leaps(1969)
        + months[..index].iter().sum::<u64>()
        + day
        - 1;
    Some(days * 86400 + hour * 3600 + minute * 60 + second + extra)
}
