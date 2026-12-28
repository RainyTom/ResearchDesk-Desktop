use serde::{Deserialize, Serialize};

/// The translation target is independent of the interface language.
#[derive(Default, Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TargetLanguage {
    #[default]
    SimplifiedChinese,
    TraditionalChinese,
    English,
    Japanese,
    Korean,
    Spanish,
    French,
    German,
    Russian,
    Portuguese,
    Italian,
}

impl TargetLanguage {
    /// Display order in the reader's language picker.
    pub const ALL: [Self; 11] = [
        Self::SimplifiedChinese,
        Self::TraditionalChinese,
        Self::English,
        Self::Japanese,
        Self::Korean,
        Self::Spanish,
        Self::French,
        Self::German,
        Self::Russian,
        Self::Portuguese,
        Self::Italian,
    ];

    /// Localized display name; never used as a persistence key.
    pub fn label(self) -> &'static str {
        match self {
            Self::SimplifiedChinese => rd_core::tr!("Simplified Chinese", "简体中文"),
            Self::TraditionalChinese => rd_core::tr!("Traditional Chinese", "繁体中文"),
            Self::English => rd_core::tr!("English", "英语"),
            Self::Japanese => rd_core::tr!("Japanese", "日语"),
            Self::Korean => rd_core::tr!("Korean", "韩语"),
            Self::Spanish => rd_core::tr!("Spanish", "西班牙语"),
            Self::French => rd_core::tr!("French", "法语"),
            Self::German => rd_core::tr!("German", "德语"),
            Self::Russian => rd_core::tr!("Russian", "俄语"),
            Self::Portuguese => rd_core::tr!("Portuguese", "葡萄牙语"),
            Self::Italian => rd_core::tr!("Italian", "意大利语"),
        }
    }

    /// Canonical prompt and cache identifier, including the original Chinese cache key.
    pub const fn prompt(self) -> &'static str {
        match self {
            Self::SimplifiedChinese => "简体中文",
            Self::TraditionalChinese => "繁体中文",
            Self::English => "英语",
            Self::Japanese => "日语",
            Self::Korean => "韩语",
            Self::Spanish => "西班牙语",
            Self::French => "法语",
            Self::German => "德语",
            Self::Russian => "俄语",
            Self::Portuguese => "葡萄牙语",
            Self::Italian => "意大利语",
        }
    }

    /// BCP 47 language tag for PDF metadata and model capability checks.
    pub const fn tag(self) -> &'static str {
        match self {
            Self::SimplifiedChinese => "zh-Hans",
            Self::TraditionalChinese => "zh-Hant",
            Self::English => "en",
            Self::Japanese => "ja",
            Self::Korean => "ko",
            Self::Spanish => "es",
            Self::French => "fr",
            Self::German => "de",
            Self::Russian => "ru",
            Self::Portuguese => "pt",
            Self::Italian => "it",
        }
    }

    /// Suggested PDF basename, flagging any untranslated original content.
    pub fn filename(self, partial: bool) -> String {
        if self == Self::SimplifiedChinese {
            return if partial {
                "中文译稿（含未译原文）.pdf".into()
            } else {
                "中文译稿.pdf".into()
            };
        }
        let language = self.label();
        if partial {
            rd_core::trf!(
                "{language} translation (includes untranslated text).pdf",
                "{language}译稿（含未译原文）.pdf"
            )
        } else {
            rd_core::trf!("{language} translation.pdf", "{language}译稿.pdf")
        }
    }
}
