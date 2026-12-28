//! Attach saved project PDF evidence to an immutable plan by paper role, without storing quotes or paths.
use rd_core::{DeskError, Evidence, EvidenceId, Result, Revision, Source};
use serde::{Deserialize, Serialize};
pub(crate) const LIMIT: usize = 12;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Role {
    Baseline,
    Inspiration,
    Supports,
    Challenges,
}
impl Role {
    pub(crate) const ALL: [Self; 4] = [
        Self::Baseline,
        Self::Inspiration,
        Self::Supports,
        Self::Challenges,
    ];
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Baseline => rd_core::tr!("Baseline", "基线"),
            Self::Inspiration => rd_core::tr!("Inspiration", "启发"),
            Self::Supports => rd_core::tr!("Supports", "支持"),
            Self::Challenges => rd_core::tr!("Challenges", "挑战"),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PaperLink {
    pub id: EvidenceId,
    pub sha: Revision,
    pub page: u32,
    pub role: Role,
    fingerprint: Revision,
}
impl PaperLink {
    pub(crate) fn capture(e: &Evidence, role: Role) -> Option<Self> {
        let Source::Pdf { sha, page, .. } = &e.source else {
            return None;
        };
        if *page == 0 || e.excerpt.trim().is_empty() {
            return None;
        }
        Some(Self {
            id: e.id,
            sha: *sha,
            page: *page,
            role,
            fingerprint: fingerprint_of(&e.source, &e.excerpt)?,
        })
    }
    pub(crate) fn matches(&self, e: &Evidence) -> bool {
        let Source::Pdf { sha, page, .. } = &e.source else {
            return false;
        };
        self.id == e.id
            && self.sha == *sha
            && self.page == *page
            && fingerprint_of(&e.source, &e.excerpt).as_ref() == Some(&self.fingerprint)
    }
    pub(crate) fn resolve<'a>(&self, sources: &'a [Evidence]) -> Option<&'a Evidence> {
        sources.iter().find(|e| self.matches(e))
    }
}
pub(super) fn validate(links: &[PaperLink]) -> Result<()> {
    if links.len() > LIMIT {
        return Err(DeskError::Invalid(
            rd_core::tr!(
                "Too many paper links. Attach at most 12 excerpts.",
                "论文链接过多，最多附加 12 段证据。"
            )
            .into(),
        ));
    }
    for (i, link) in links.iter().enumerate() {
        if link.page == 0 {
            return Err(DeskError::Invalid(
                rd_core::tr!(
                    "Paper evidence page must be at least 1.",
                    "论文证据页码必须大于等于 1。"
                )
                .into(),
            ));
        }
        if links[..i].iter().any(|other| other.id == link.id) {
            return Err(DeskError::Conflict(
                rd_core::tr!("This excerpt is already linked.", "这段证据已关联。").into(),
            ));
        }
    }
    Ok(())
}
pub(super) fn check(store: &rd_store::Store, key: &str, links: &[PaperLink]) -> Result<()> {
    validate(links)?;
    for link in links {
        let persisted = store
            .get::<Evidence>(rd_store::Table::Evidence, key, &link.id.to_string())?
            .ok_or_else(|| {
                DeskError::Conflict(
                    rd_core::tr!(
                        "Saved paper evidence is missing. Refresh and attach it again.",
                        "已保存的论文证据缺失，请刷新后重新附加。"
                    )
                    .into(),
                )
            })?;
        if !link.matches(&persisted) {
            return Err(DeskError::Conflict(
                rd_core::tr!(
                    "Saved paper evidence changed. Refresh and attach it again.",
                    "已保存的论文证据已变更，请刷新后重新附加。"
                )
                .into(),
            ));
        }
    }
    Ok(())
}
fn fingerprint_of(source: &Source, excerpt: &str) -> Option<Revision> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, &(source, excerpt)).ok()?;
    Some(Revision(hash.finalize().into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    const A: u128 = 1;
    const B: u128 = 2;
    fn ev(id: u128, sha: u8, page: u32, width: u16, excerpt: &str) -> Evidence {
        Evidence {
            id: EvidenceId(uuid::Uuid::from_u128(id)),
            source: Source::Pdf {
                sha: Revision::of(&[sha]),
                page,
                boxes: vec![rd_core::Rect10000([0, 0, width, 5000])],
            },
            excerpt: excerpt.into(),
            verified: false,
        }
    }
    #[test]
    fn capture_rejects_invalid_page_and_excerpt() {
        assert!(PaperLink::capture(&ev(A, 1, 0, 4000, "quote"), Role::Baseline).is_none());
        assert!(PaperLink::capture(&ev(A, 1, 1, 4000, ""), Role::Baseline).is_none());
        assert!(PaperLink::capture(&ev(A, 1, 1, 4000, "  "), Role::Baseline).is_none());
        let link = PaperLink::capture(&ev(A, 1, 1, 4000, "secret quote"), Role::Supports)
            .expect("valid pdf");
        assert!(!serde_json::to_string(&link)
            .expect("serialize")
            .contains("secret quote"));
    }
    #[test]
    fn matches_detects_changes_but_not_verified_toggle() {
        let base = ev(A, 7, 3, 4000, "evidence quote");
        let link = PaperLink::capture(&base, Role::Baseline).expect("valid pdf");
        let mut toggled = base.clone();
        toggled.verified = true;
        assert!(link.matches(&toggled));
        assert_eq!(link.resolve(std::slice::from_ref(&toggled)), Some(&toggled));
        assert!(!link.matches(&ev(A, 8, 3, 4000, "evidence quote")));
        assert!(!link.matches(&ev(A, 7, 4, 4000, "evidence quote")));
        assert!(!link.matches(&ev(A, 7, 3, 4001, "evidence quote")));
        assert!(!link.matches(&ev(A, 7, 3, 4000, "changed quote")));
        assert!(link
            .resolve(&[ev(B, 7, 3, 4000, "evidence quote")])
            .is_none());
    }
    #[test]
    fn links_are_scoped_and_the_project_record_cannot_be_replaced_silently() -> Result<()> {
        let temp = tempfile::Builder::new()
            .prefix("rd-linked-evidence-")
            .tempdir()?;
        let store = rd_store::Store::open(temp.path())?;
        let mut item = ev(A, 7, 6, 4000, "selection evidence");
        let links = [PaperLink::capture(&item, Role::Supports).unwrap()];
        store.put(
            rd_store::Table::Evidence,
            "ws/a",
            &item.id.to_string(),
            &item,
        )?;
        check(&store, "ws/a", &links)?;
        assert!(check(&store, "ws/b", &links).is_err());
        item.excerpt.push('!');
        store.put(
            rd_store::Table::Evidence,
            "ws/a",
            &item.id.to_string(),
            &item,
        )?;
        assert!(check(&store, "ws/a", &links).is_err());
        Ok(())
    }
    #[test]
    fn validate_rejects_duplicates_bad_page_and_over_limit() {
        let base = ev(A, 7, 3, 4000, "evidence quote");
        let link = PaperLink::capture(&base, Role::Baseline).expect("valid pdf");
        let duplicate = PaperLink::capture(&base, Role::Challenges).expect("valid pdf");
        assert!(validate(&[link.clone(), duplicate]).is_err());
        let mut bad = link.clone();
        bad.page = 0;
        assert!(validate(&[bad]).is_err());
        let many: Vec<PaperLink> = (0..LIMIT + 1)
            .map(|i| {
                let mut item = link.clone();
                item.id = EvidenceId(uuid::Uuid::from_u128(1 + i as u128));
                item
            })
            .collect();
        assert!(validate(&many).is_err());
        assert!(validate(&[link]).is_ok());
    }
}
