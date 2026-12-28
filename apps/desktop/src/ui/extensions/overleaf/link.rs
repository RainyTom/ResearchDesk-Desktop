// Project-scoped Overleaf Cloud links. Pure value type; no network, UI, query, or secrets.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct ProjectLink(String);

impl ProjectLink {
    pub(super) fn parse(input: &str) -> Option<Self> {
        if !input.is_ascii() || input.bytes().any(|b| b < 0x20 || b == 0x7f) {
            return None;
        }
        let s = input.trim_matches(' ');
        if s.is_empty() || s.bytes().any(|b| b <= 0x20) || s.contains(['?', '#', '@', '%', '\\']) {
            return None;
        }
        let rest = s.strip_prefix("https://")?;
        let slash = rest.find('/')?;
        let (host, path) = (&rest[..slash], &rest[slash..]);
        let raw = match host {
            "www.overleaf.com" | "overleaf.com" => path.strip_prefix("/project/")?,
            "git.overleaf.com" => path.strip_prefix('/')?,
            _ => return None,
        };
        let id = raw.strip_suffix('/').unwrap_or(raw);
        if !(6..=64).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return None;
        }
        Some(Self(id.to_owned()))
    }

    pub(super) fn web(&self) -> String {
        format!("https://www.overleaf.com/project/{}", self.0)
    }

    pub(super) fn git(&self) -> String {
        format!("https://git.overleaf.com/{}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_and_normalizes() {
        let cases = [
            ("https://www.overleaf.com/project/1234567", "1234567"),
            ("https://overleaf.com/project/AbC123/", "AbC123"),
            (
                " https://git.overleaf.com/5f8d0c1a2b3e4f60718293a4 ",
                "5f8d0c1a2b3e4f60718293a4",
            ),
            ("https://www.overleaf.com/project/123456", "123456"),
        ];
        for (input, id) in cases {
            let link = ProjectLink::parse(input).unwrap();
            assert_eq!(link.web(), format!("https://www.overleaf.com/project/{id}"));
            assert_eq!(link.git(), format!("https://git.overleaf.com/{id}"));
        }
        let max = format!("https://git.overleaf.com/{}/", "a".repeat(64));
        assert!(ProjectLink::parse(&max).is_some());
    }

    #[test]
    fn rejects_controls_and_odd_forms() {
        let cases = [
            "http://www.overleaf.com/project/1234567",
            "https://www.overleaf.com:443/project/1234567",
            "https://user:pass@www.overleaf.com/project/1234567",
            "https://www.overleaf.com/project/1234567?download=pdf",
            "https://www.overleaf.com/project/1234567#top",
            "https://api.overleaf.com/project/1234567",
            "https://www.overleaf.com/project/../1234567",
            "https://www.overleaf.com/project/%31%32%33%34%35%36%37",
            "https://www.overleaf.com/read/1234567",
            "https://www.overleaf.com/project/12345",
            "https://www.overleaf.com/project/1234567//",
            "https://www.overleaf.com/project/1234567/extra",
            "https://git.overleaf.com/project/1234567",
            "\thttps://www.overleaf.com/project/1234567",
            "https://www.overleaf.com/project/123456\n",
            "https://www.overleaf.com/project/1234\u{200b}67",
            "",
        ];
        for input in cases {
            assert!(ProjectLink::parse(input).is_none(), "{input:?}");
        }
        let long = format!("https://www.overleaf.com/project/{}", "a".repeat(65));
        assert!(ProjectLink::parse(&long).is_none());
    }
}
