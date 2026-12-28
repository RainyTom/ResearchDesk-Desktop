use super::{protect, BlockRequest, Translation, SPANS};

/// Rebuilds the reply only when reordering real protected tokens is its sole defect.
fn restored(request: &BlockRequest, reply: &str) -> Option<String> {
    let spans = &request.protected_spans;
    if request.text.matches('⟦').count() != spans.len()
        || request.text.matches('⟧').count() != spans.len()
    {
        return None;
    }
    let mut rest = reply.trim();
    if rest.is_empty() {
        return None;
    }
    let mut seen = vec![false; spans.len()];
    let mut text = String::with_capacity(rest.len());
    let (mut plain, mut last, mut reordered) = (0, None, false);
    while let Some(pos) = rest.find('⟦') {
        let chunk = &rest[..pos];
        if chunk.contains('⟧') {
            return None;
        }
        let marker = rest[pos..].strip_prefix("⟦RD")?;
        let close = marker.find('⟧')?;
        let digits = &marker[..close];
        if digits.is_empty()
            || !digits.bytes().all(|b| b.is_ascii_digit())
            || (digits.starts_with('0') && digits.len() > 1)
        {
            return None;
        }
        let index = digits.parse::<usize>().ok()?;
        let span = spans.get(index)?;
        if seen[index] {
            return None;
        }
        seen[index] = true;
        text.push_str(chunk);
        if !span.is_empty() {
            if SPANS.is_match(&text[plain..]) {
                return None;
            }
            text.push_str(span);
            plain = text.len();
            reordered |= last.is_some_and(|prior| prior > index);
            last = Some(index);
        }
        rest = &marker[close + '⟧'.len_utf8()..];
    }
    if rest.contains('⟧') {
        return None;
    }
    text.push_str(rest);
    if SPANS.is_match(&text[plain..])
        || spans
            .iter()
            .enumerate()
            .any(|(i, s)| !s.is_empty() && !seen[i])
    {
        return None;
    }
    if !reordered || text.trim().is_empty() || text.contains(['⟦', '⟧']) {
        return None;
    }
    Some(text)
}

impl Translation {
    /// Display-only proofreading aid; this never promotes the record to complete.
    pub fn review_candidate(&self) -> Option<String> {
        if !self.needs_review || self.original.contains("⟦RD") {
            return None;
        }
        let request = protect(
            &self.original,
            self.key.block,
            self.key.target_language.clone(),
        );
        restored(&request, &self.text)
    }
}

#[cfg(test)]
mod tests {
    use super::super::BlockId;
    use super::*;

    const ORIGINAL: &str = "Move line 4 in Algorithm 1. Note the caption length.";

    fn request() -> BlockRequest {
        protect(ORIGINAL, BlockId::of(b"algorithm-1"), "zh-Hans".into())
    }
    #[test]
    fn reordered_line_4_in_algorithm_1_restores_chinese_order() {
        let req = request();
        let reply = "将《Algorithm ⟦RD1⟧》第 ⟦RD0⟧ 行移入正文，第二句保留标题长度。";
        assert_eq!(
            restored(&req, reply).as_deref(),
            Some("将《Algorithm 1》第 4 行移入正文，第二句保留标题长度。")
        );
    }
    #[test]
    fn hnsw_line_reference_remains_ineligible_for_auto_accept() {
        let text = "For every inserted element an integer maximum layer l is randomly selected with an exponentially decaying probability distribution (normalized by the mL parameter, see line 4 in alg. 1).";
        let req = protect(text, BlockId::of(text.as_bytes()), "简体中文".into());
        let tag = |value: &str| {
            format!(
                "⟦RD{}⟧",
                req.protected_spans.iter().position(|s| s == value).unwrap()
            )
        };
        let proposal = format!(
            "每次插入时随机选择层级，参见算法 {} 中的第 {} 行。",
            tag("1"),
            tag("4")
        );
        assert!(super::super::restore(&req, &proposal).is_none());
        assert_eq!(
            restored(&req, &proposal).as_deref(),
            Some("每次插入时随机选择层级，参见算法 1 中的第 4 行。")
        );
        assert!(restored(&req, &req.text).is_none());
    }
    #[test]
    fn missing_repeated_and_invented_tokens_fail() {
        let req = request();
        assert!(restored(&req, "将《Algorithm ⟦RD1⟧》移入正文。").is_none());
        assert!(restored(&req, "第 ⟦RD0⟧ 行见 Algorithm ⟦RD1⟧，再见 ⟦RD1⟧。").is_none());
        assert!(restored(&req, "将《Algorithm ⟦RD1⟧》第 ⟦RD0⟧ 行以 9 移入正文。").is_none());
    }
    #[test]
    fn empty_marker_splitting_invented_number_fails() {
        let req = request();
        let empty = req
            .protected_spans
            .iter()
            .position(|s| s.is_empty())
            .expect("sentence marker");
        assert!(restored(
            &req,
            &format!("将《Algorithm ⟦RD1⟧》第 ⟦RD0⟧ 行 12⟦RD{empty}⟧34 移入正文。")
        )
        .is_none());
        assert!(restored(
            &req,
            &format!("将《Algorithm ⟦RD1⟧》第 ⟦RD0⟧ 行 http⟦RD{empty}⟧s://example.com 移入正文。")
        )
        .is_none());
    }
    #[test]
    fn raw_placeholder_injection_and_collision_fail() {
        let req = request();
        let tainted = protect(
            "See ⟦RD0⟧ at line 4 in Algorithm 1.",
            BlockId::of(b"tainted"),
            "zh-Hans".into(),
        );
        assert!(restored(&tainted, "见 Algorithm ⟦RD1⟧ 第 ⟦RD0⟧ 行。").is_none());
        assert!(restored(&req, "将《Algorithm ⟦RD99⟧》第 ⟦RD0⟧ 行移入正文。").is_none());
        assert!(restored(&req, "将《Algorithm ⟦RD01⟧》第 ⟦RD0⟧ 行移入正文。").is_none());
    }
}
