//! Publication-venue recognition from the venue string alone.
//!
//! Ranks follow the CCF recommended-list categories (2022 edition) for the
//! venues in the table below. A venue that is not in the table keeps an empty
//! rank instead of an invented one; the kind still falls back to a name
//! heuristic (`Transactions`/`Journal` → journal, `arXiv` → preprint).
use rd_core::tr;
use serde::{Deserialize, Serialize};

/// Kind of publication venue stored with every paper record.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VenueKind {
    #[default]
    Unknown,
    Journal,
    Conference,
    Workshop,
    Preprint,
}

impl VenueKind {
    /// Localized display label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Unknown => tr!("Unknown", "未知"),
            Self::Journal => tr!("Journal", "期刊"),
            Self::Conference => tr!("Conference", "会议"),
            Self::Workshop => tr!("Workshop", "研讨会"),
            Self::Preprint => tr!("Preprint", "预印本"),
        }
    }

    /// Stable stored token, independent of locale.
    pub fn token(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Journal => "journal",
            Self::Conference => "conference",
            Self::Workshop => "workshop",
            Self::Preprint => "preprint",
        }
    }
}

/// One table row: normalized aliases, kind and CCF rank (empty = not listed).
type Row = (&'static [&'static str], VenueKind, &'static str);

const CONFERENCE: VenueKind = VenueKind::Conference;
const JOURNAL: VenueKind = VenueKind::Journal;

const TABLE: &[Row] = &[
    // Journals, CCF A.
    (&["journal of the acm", "j acm"], JOURNAL, "A"),
    (
        &[
            "transactions on pattern analysis and machine intelligence",
            "tpami",
        ],
        JOURNAL,
        "A",
    ),
    (
        &["transactions on knowledge and data engineering", "tkde"],
        JOURNAL,
        "A",
    ),
    (&["siam journal on computing"], JOURNAL, "A"),
    (&["communications of the acm"], JOURNAL, "A"),
    // AI / ML conferences, CCF A.
    (
        &["neural information processing systems", "neurips", "nips"],
        CONFERENCE,
        "A",
    ),
    (
        &["international conference on machine learning", "icml"],
        CONFERENCE,
        "A",
    ),
    (
        &["aaai conference on artificial intelligence", "aaai"],
        CONFERENCE,
        "A",
    ),
    (
        &[
            "international joint conference on artificial intelligence",
            "ijcai",
        ],
        CONFERENCE,
        "A",
    ),
    (
        &["computer vision and pattern recognition", "cvpr"],
        CONFERENCE,
        "A",
    ),
    (
        &["international conference on computer vision", "iccv"],
        CONFERENCE,
        "A",
    ),
    (
        &[
            "annual meeting of the association for computational linguistics",
            "acl",
        ],
        CONFERENCE,
        "A",
    ),
    (
        &[
            "conference on empirical methods in natural language processing",
            "emnlp",
        ],
        CONFERENCE,
        "A",
    ),
    (&["siggraph"], CONFERENCE, "A"),
    (
        &["acm multimedia", "multimedia conference"],
        CONFERENCE,
        "A",
    ),
    // AI / ML conferences, CCF B.
    (
        &[
            "international conference on learning representations",
            "iclr",
        ],
        CONFERENCE,
        "B",
    ),
    (
        &["european conference on computer vision", "eccv"],
        CONFERENCE,
        "B",
    ),
    (
        &["international conference on data mining", "icdm"],
        CONFERENCE,
        "B",
    ),
    (
        &["conference on information and knowledge management", "cikm"],
        CONFERENCE,
        "B",
    ),
    (&["web search and data mining", "wsdm"], CONFERENCE, "B"),
    (&["north american chapter"], CONFERENCE, "B"),
    (
        &["international conference on automated planning"],
        CONFERENCE,
        "B",
    ),
    (
        &["autonomous agents and multiagent systems", "aamas"],
        CONFERENCE,
        "B",
    ),
    (
        &["uncertainty in artificial intelligence", "uai"],
        CONFERENCE,
        "B",
    ),
    // Systems and architecture, CCF A.
    (&["operating systems principles", "sosp"], CONFERENCE, "A"),
    (
        &["operating systems design and implementation", "osdi"],
        CONFERENCE,
        "A",
    ),
    (&["file and storage technologies", "fast"], CONFERENCE, "A"),
    (
        &["architectural support for programming languages", "asplos"],
        CONFERENCE,
        "A",
    ),
    (&["computer architecture", "isca"], CONFERENCE, "A"),
    (
        &["high performance computer architecture", "hpca"],
        CONFERENCE,
        "A",
    ),
    (&["microarchitecture", "micro"], CONFERENCE, "A"),
    (
        &["principles and practice of parallel programming", "ppopp"],
        CONFERENCE,
        "A",
    ),
    (
        &["usenix annual technical conference", "atc"],
        CONFERENCE,
        "A",
    ),
    // Systems, CCF B.
    (
        &["european conference on computer systems", "eurosys"],
        CONFERENCE,
        "B",
    ),
    (&["infocom"], CONFERENCE, "B"),
    (
        &[
            "international conference on distributed computing systems",
            "icdcs",
        ],
        CONFERENCE,
        "B",
    ),
    // Databases and IR, CCF A.
    (
        &[
            "very large data bases",
            "vldb",
            "proceedings of the vldb endowment",
        ],
        CONFERENCE,
        "A",
    ),
    (&["management of data", "sigmod"], CONFERENCE, "A"),
    (&["principles of database systems", "pods"], CONFERENCE, "A"),
    (
        &["knowledge discovery and data mining", "kdd"],
        CONFERENCE,
        "A",
    ),
    (
        &["research and development in information retrieval", "sigir"],
        CONFERENCE,
        "A",
    ),
    // Databases, CCF B.
    (&["data engineering", "icde"], CONFERENCE, "B"),
    (&["extending database technology", "edbt"], CONFERENCE, "B"),
    // Software engineering, CCF A/B.
    (
        &["international conference on software engineering", "icse"],
        CONFERENCE,
        "A",
    ),
    (
        &["foundations of software engineering", "fse"],
        CONFERENCE,
        "A",
    ),
    (&["automated software engineering", "ase"], CONFERENCE, "B"),
    (
        &["software testing analysis and verification", "issta"],
        CONFERENCE,
        "B",
    ),
    // Theory, CCF A.
    (
        &["symposium on theory of computing", "stoc"],
        CONFERENCE,
        "A",
    ),
    (
        &["foundations of computer science", "focs"],
        CONFERENCE,
        "A",
    ),
    (
        &["symposium on discrete algorithms", "soda"],
        CONFERENCE,
        "A",
    ),
    // Security, CCF A.
    (
        &["symposium on security and privacy", "ieee s&p", "oakland"],
        CONFERENCE,
        "A",
    ),
    (&["usenix security"], CONFERENCE, "A"),
    (
        &["computer and communications security", "ccs"],
        CONFERENCE,
        "A",
    ),
    (&["cryptology conference", "crypto"], CONFERENCE, "A"),
    (
        &[
            "theory and application of cryptographic techniques",
            "eurocrypt",
        ],
        CONFERENCE,
        "A",
    ),
    // HCI, CCF A.
    (
        &["human factors in computing systems", "chi"],
        CONFERENCE,
        "A",
    ),
    (
        &["user interface software and technology", "uist"],
        CONFERENCE,
        "A",
    ),
    // Networking, CCF A.
    (
        &["communications architectures and protocols", "sigcomm"],
        CONFERENCE,
        "A",
    ),
    (
        &["networked systems design and implementation", "nsdi"],
        CONFERENCE,
        "A",
    ),
];

fn normalize(venue: &str) -> String {
    let mut out = String::with_capacity(venue.len());
    let mut last_space = true;
    for ch in venue.to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            last_space = false;
        } else if !last_space {
            out.push(' ');
            last_space = true;
        }
    }
    out.trim().to_owned()
}

/// Recognize `(kind, ccf_rank)` for a venue string. Rank is empty when the
/// venue is not in the CCF table above; never guessed.
pub fn recognize(venue: &str) -> (VenueKind, &'static str) {
    let text = format!(" {} ", normalize(venue));
    if text.contains(" arxiv ") {
        return (VenueKind::Preprint, "");
    }
    for (aliases, kind, rank) in TABLE {
        if aliases
            .iter()
            .any(|alias| text.contains(&format!(" {alias} ")))
        {
            return (*kind, rank);
        }
    }
    let kind = if text.contains(" transactions ") || text.contains(" journal ") {
        VenueKind::Journal
    } else if text.contains(" workshop ") {
        VenueKind::Workshop
    } else if text.contains(" conference ")
        || text.contains(" symposium ")
        || text.contains(" proceedings ")
    {
        VenueKind::Conference
    } else {
        VenueKind::Unknown
    };
    (kind, "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_hits_and_heuristics() {
        assert_eq!(
            recognize("IEEE Transactions on Pattern Analysis and Machine Intelligence"),
            (VenueKind::Journal, "A")
        );
        assert_eq!(recognize("NeurIPS 2024"), (VenueKind::Conference, "A"));
        assert_eq!(
            recognize("arXiv:2401.00001 [cs.IR]"),
            (VenueKind::Preprint, "")
        );
        assert_eq!(
            recognize("Journal of an Obscure Topic"),
            (VenueKind::Journal, "")
        );
        assert_eq!(recognize(""), (VenueKind::Unknown, ""));
    }
}
