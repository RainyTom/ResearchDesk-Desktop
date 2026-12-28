//! The reader sends language names; the installer and export pipeline use BCP 47 tags.
use super::TranslationPreset;

pub(crate) struct Target {
    pub tag: &'static str,
    pub prompt: &'static str,
    pub english: &'static str,
}

pub(crate) fn target(input: &str) -> Option<Target> {
    let (tag, prompt, english) = match input.trim() {
        "zh" | "zh-CN" | "zh_CN" | "zh-Hans" | "zh-Hans-CN" | "中文" | "简体中文" | "Chinese"
        | "Simplified Chinese" => ("zh-Hans", "简体中文", "Chinese"),
        "zh-TW"
        | "zh_TW"
        | "zh-HK"
        | "zh-Hant"
        | "zh-Hant-TW"
        | "繁体中文"
        | "繁體中文"
        | "Traditional Chinese" => ("zh-Hant", "繁体中文", "Traditional Chinese"),
        "en" | "英语" | "English" => ("en", "英语", "English"),
        "ja" | "日语" | "Japanese" => ("ja", "日语", "Japanese"),
        "ko" | "韩语" | "Korean" => ("ko", "韩语", "Korean"),
        "es" | "西班牙语" | "Spanish" => ("es", "西班牙语", "Spanish"),
        "fr" | "法语" | "French" => ("fr", "法语", "French"),
        "de" | "德语" | "German" => ("de", "德语", "German"),
        "ru" | "俄语" | "Russian" => ("ru", "俄语", "Russian"),
        "pt" | "葡萄牙语" | "Portuguese" => ("pt", "葡萄牙语", "Portuguese"),
        "it" | "意大利语" | "Italian" => ("it", "意大利语", "Italian"),
        _ => return None,
    };
    Some(Target {
        tag,
        prompt,
        english,
    })
}

impl TranslationPreset {
    /// Supported reader target for this template. LMT and Gemma require an explicit English source.
    pub fn supports_target(self, tag: &str) -> bool {
        let Some(language) = target(tag) else {
            return false;
        };
        match self {
            // Neither NiuTrans nor Index publishes a separate Traditional Chinese direction.
            Self::Lmt4 | Self::Lmt06 => !matches!(language.tag, "en" | "zh-Hant"),
            Self::Gemma4 => language.tag != "en",
            Self::Index => language.tag != "zh-Hant",
            Self::HyMt2 | Self::HyMt3 => true,
        }
    }
}
