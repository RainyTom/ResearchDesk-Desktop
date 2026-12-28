//! Decorative model and agent marks. Inferred publishers never select a route or account.
use egui::{
    cache::FramePublisher, emath::GuiRounding as _, epaint::util::hash, pos2, Color32, ColorImage,
    Context, Rect, Sense, TextureHandle, TextureId, TextureOptions, Ui, Vec2,
};
use resvg::{tiny_skia, usvg};

struct Logo {
    name: &'static str,
    svg: &'static str,
    publisher: &'static str,
    families: &'static [&'static str],
    aliases: &'static [&'static str],
}

macro_rules! logo {
    ($name:literal, $publisher:literal, $families:expr, $aliases:expr) => {
        Logo {
            name: $name,
            svg: include_str!(concat!("brand/", $name, ".svg")),
            publisher: $publisher,
            families: $families,
            aliases: $aliases,
        }
    };
}

// Model families accept version suffixes. Account and harness aliases match in full only.
// The icon source, pinned version and redistribution terms are in brand/LICENSE.txt.
const LOGOS: &[Logo] = &[
    logo!(
        "openai",
        "OpenAI",
        &["gpt", "chatgpt", "o1", "o3", "o4"],
        &["openai"]
    ),
    logo!("codex-color", "OpenAI", &["codex"], &["openai-codex"]),
    logo!(
        "claude-color",
        "Anthropic",
        &["claude", "sonnet", "opus", "haiku"],
        &["opusplan"]
    ),
    logo!("anthropic", "Anthropic", &[], &["anthropic"]),
    logo!("gemini-color", "Google", &["gemini"], &[]),
    logo!("gemma-color", "Google", &["gemma"], &[]),
    logo!(
        "google-color",
        "Google",
        &[],
        &["google", "google-ai", "google-vertex"]
    ),
    logo!(
        "antigravity-color",
        "Google",
        &[],
        &["antigravity", "google-antigravity", "agy"]
    ),
    logo!("deepseek-color", "DeepSeek", &["deepseek"], &["dsh"]),
    logo!("qwen-color", "Qwen", &["qwen", "qwq", "qvq"], &["通义千问"]),
    logo!("meta-color", "Meta", &["llama", "meta-llama"], &["meta"]),
    logo!("muse-color", "Meta", &["muse-spark", "muse-ember"], &[]),
    logo!("chatglm-color", "Zhipu", &["glm", "chatglm"], &[]),
    logo!(
        "zhipu-color",
        "Zhipu",
        &[],
        &["zhipu", "zhipuai", "z.ai", "zai", "智谱"]
    ),
    logo!("kimi-color", "Moonshot", &["kimi"], &[]),
    logo!(
        "moonshot",
        "Moonshot",
        &["moonshot-v"],
        &["moonshot", "moonshotai", "月之暗面"]
    ),
    logo!(
        "mistral-color",
        "Mistral",
        &[
            "mistral",
            "mixtral",
            "ministral",
            "codestral",
            "devstral",
            "pixtral",
            "magistral"
        ],
        &["mistralai"]
    ),
    logo!("grok", "xAI", &["grok"], &[]),
    logo!("xai", "xAI", &[], &["xai", "x-ai", "x.ai"]),
    logo!("minimax-color", "MiniMax", &["minimax"], &[]),
    logo!(
        "hunyuan-color",
        "Hunyuan",
        &["hy-mt", "hy_mt", "hymt", "hunyuan"],
        &["tencent", "tencent hunyuan", "腾讯混元"]
    ),
    logo!(
        "bilibiliindex",
        "Bilibili",
        &["index-translate", "index_translate"],
        &["bilibili", "indexteam", "哔哩哔哩"]
    ),
    logo!(
        "xiaomimimo",
        "Xiaomi",
        &["mimo", "xiaomi-mimo"],
        &["xiaomi"]
    ),
    logo!(
        "doubao-color",
        "ByteDance",
        &["doubao", "seed-code"],
        &["bytedance", "豆包"]
    ),
    logo!("stepfun-color", "StepFun", &["step"], &["stepfun"]),
    logo!("baidu-color", "Baidu", &["ernie"], &["baidu", "文心一言"]),
    logo!(
        "cohere-color",
        "Cohere",
        &["command-r", "command-a"],
        &["cohere"]
    ),
    logo!("nvidia-color", "NVIDIA", &["nemotron"], &["nvidia"]),
    logo!("microsoft-color", "Microsoft", &["phi"], &["microsoft"]),
    logo!(
        "azure-color",
        "Microsoft Azure",
        &[],
        &["azure", "azure-openai", "microsoft azure"]
    ),
    logo!(
        "perplexity-color",
        "Perplexity",
        &["sonar"],
        &["perplexity"]
    ),
    logo!(
        "opencode",
        "OpenCode",
        &[],
        &["opencode", "opencode-go", "opencode-zen"]
    ),
    logo!("pi", "Pi", &[], &["pi", "oh-my-pi", "omp"]),
    logo!("amp-color", "Amp", &[], &["amp"]),
    logo!("openrouter-color", "OpenRouter", &[], &["openrouter"]),
    logo!(
        "githubcopilot",
        "GitHub Copilot",
        &[],
        &["github-copilot", "github copilot"]
    ),
    logo!(
        "huggingface-color",
        "Hugging Face",
        &[],
        &["huggingface", "hugging face"]
    ),
    logo!("ollama", "Ollama", &[], &["ollama"]),
    logo!("lmstudio", "LM Studio", &[], &["lmstudio", "lm studio"]),
];

fn family(name: &str, stem: &str) -> bool {
    let Some((head, suffix)) = name.split_at_checked(stem.len()) else {
        return false;
    };
    head.eq_ignore_ascii_case(stem)
        && match suffix.as_bytes().first().copied() {
            None | Some(b'-' | b'_' | b' ') => true,
            Some(b'0'..=b'9') => !stem.ends_with(|c: char| c.is_ascii_digit()),
            _ => false,
        }
}

fn lookup(id: &str) -> Option<&'static Logo> {
    if id.contains("://") {
        return None;
    }
    // Strip routing namespaces, quantization tags and harness-specific effort selectors.
    let model = id
        .rsplit('/')
        .next()?
        .split([':', '#', '@', '['])
        .next()?
        .trim();
    LOGOS.iter().find(|logo| {
        logo.families.iter().any(|stem| family(model, stem))
            || logo
                .aliases
                .iter()
                .any(|alias| model.eq_ignore_ascii_case(alias))
    })
}

/// Display-only publisher for a model ID, independent of its routing prefix.
pub(crate) fn vendor(id: &str) -> Option<&'static str> {
    lookup(id).map(|logo| logo.publisher)
}

/// Reserve a square in logical points beside the caller's accessible model label.
pub(crate) fn mark(ui: &mut Ui, id: &str, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint(ui, rect, id);
}

/// Center a decorative mark inside an existing control without adding a hit target.
pub(crate) fn paint(ui: &Ui, rect: Rect, id: &str) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let scale = ui.pixels_per_point();
    let side = rect.width().min(rect.height());
    let square = Rect::from_center_size(rect.center(), Vec2::splat(side)).round_to_pixels(scale);
    let px = (square.width() * scale).round().clamp(1., 256.) as u32;
    let texture = texture(ui.ctx(), id, px, ui.visuals().dark_mode);
    let uv = Rect::from_min_max(pos2(0., 0.), pos2(1., 1.));
    ui.painter().image(texture, square, uv, Color32::WHITE);
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    Logo(&'static str, u32, bool),
    Emblem(u64, bool),
}

// Keep only visible marks across frames, even when browsing a large custom catalog.
type Textures = FramePublisher<Key, TextureHandle>;

fn texture(ctx: &Context, id: &str, px: u32, dark: bool) -> TextureId {
    let logo = lookup(id);
    let key = match logo {
        Some(logo) => Key::Logo(logo.name, px, dark),
        None => Key::Emblem(hash(id), dark),
    };
    let cached = ctx.memory_mut(|m| m.caches.cache::<Textures>().get(&key).cloned());
    // Texture creation must occur outside the context memory lock.
    let handle = cached.unwrap_or_else(|| {
        if let Some(image) = logo.and_then(|logo| raster(logo, px, dark)) {
            ctx.load_texture("model/logo", image, TextureOptions::LINEAR)
        } else {
            ctx.load_texture("model/emblem", fallback(id, dark), TextureOptions::NEAREST)
        }
    });
    let texture = handle.id();
    ctx.memory_mut(|m| m.caches.cache::<Textures>().set(key, handle));
    texture
}

fn raster(logo: &Logo, px: u32, dark: bool) -> Option<ColorImage> {
    let resolvers = usvg::Resolvers {
        image_href: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _, _| None),
            resolve_string: Box::new(|_, _, _| None),
        },
        ..Default::default()
    };
    let tree = usvg::Tree::from_str(logo.svg, &usvg::Options::default(), &resolvers).ok()?;
    let mut pixmap = tiny_skia::Pixmap::new(px, px)?;
    let scale = px as f32 / tree.size().width();
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let mut image = ColorImage::from_rgba_premultiplied([px as usize; 2], pixmap.data());

    // SVG currentColor defaults to black. Preserve the colored accents (e.g. Kimi)
    // and lift very dark blues on charcoal, keeping every channel premultiplied.
    if dark {
        for pixel in image.pixels_mut() {
            let [r, g, b, a] = pixel.to_array();
            if r | g | b == 0 {
                *pixel = Color32::from_white_alpha(a);
            } else {
                let luma = (3 * u16::from(r) + 6 * u16::from(g) + u16::from(b)) / 10;
                let lift = (a / 2).saturating_sub(luma as u8);
                let brighten = |c: u8| c.saturating_add(lift).min(a);
                *pixel = Color32::from_rgba_premultiplied(brighten(r), brighten(g), brighten(b), a);
            }
        }
    } else if logo.name == "openrouter-color" {
        // The lime variant needs a dark background. Use its silhouette on white.
        for pixel in image.pixels_mut() {
            *pixel = Color32::from_black_alpha(pixel.a());
        }
    }
    Some(image)
}

// A small mirrored mosaic stays legible even for IDs without a usable font glyph.
// The full routing ID contributes to both the color and the five rows.
fn fallback(id: &str, dark: bool) -> ColorImage {
    let seed = hash(id);
    let [r, g, b, ..] = seed.to_be_bytes();
    let tint = |v: u8| if dark { 142 + v / 3 } else { 42 + v / 3 };
    let ink = Color32::from_rgb(tint(r), tint(g), tint(b));
    let mut image = ColorImage::filled([5, 5], Color32::TRANSPARENT);
    for y in 0..5 {
        // Exclude entirely empty or entirely filled rows.
        let bits = 1 + ((seed >> (4 * y)) & 15) % 6;
        for x in 0..5 {
            if bits & (1 << x.min(4 - x)) != 0 {
                image[(x, y)] = ink;
            }
        }
    }
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_publisher_is_not_the_routing_account() {
        for (id, publisher) in [
            ("opencode-go/claude-sonnet-4-5#high", "Anthropic"),
            ("sonnet[1m]", "Anthropic"),
            ("OpenRouter/OPENAI/gpt-5.2-codex", "OpenAI"),
            ("ChatGPT-4o-latest", "OpenAI"),
            ("o3-mini", "OpenAI"),
            ("Gemini 3 Pro (High)", "Google"),
            ("team/DeepSeek-R1-Distill-Qwen-7B", "DeepSeek"),
            ("Qwen/Qwen3-0.6B-Q8_0.gguf", "Qwen"),
            ("meta-llama/Llama-3.2-3B", "Meta"),
            ("local/llama3:latest", "Meta"),
            ("z.ai/GLM-4.6", "Zhipu"),
            ("moonshotai/kimi-k2-thinking", "Moonshot"),
            ("Mistral-Large", "Mistral"),
            ("x-ai/grok-4", "xAI"),
            ("MiniMax-M2", "MiniMax"),
            ("tencent/Hy-MT3-1.8B-Q4_K_M.gguf", "Hunyuan"),
            ("HY_MT2-7B", "Hunyuan"),
            ("IndexTeam/Index-Translate-2B.Q8_0.gguf", "Bilibili"),
        ] {
            assert_eq!(vendor(id), Some(publisher), "{id}");
        }
        for harness in rd_platform::agents::Harness::ALL {
            assert!(vendor(harness.name()).is_some(), "{}", harness.name());
        }
    }

    #[test]
    fn unrelated_names_and_unrecognized_routes_do_not_claim_a_publisher() {
        for id in [
            "",
            "未知模型",
            "Team GPT",
            "my-openai",
            "OpenAI-compatible",
            "openair",
            "gptlab",
            "claudette",
            "llama.cpp",
            "llamaindex",
            "pipeline",
            "opencode-go/other",
            "claude/custom",
            "https://example.org/gpt-4o",
        ] {
            assert_eq!(vendor(id), None, "{id}");
        }
    }

    #[test]
    fn every_bundled_mark_has_visible_ink_on_both_palettes() {
        for logo in LOGOS {
            for dark in [false, true] {
                let image = raster(logo, 36, dark).expect(logo.name);
                assert_eq!(image.resolution(), [36, 36]);
                let visible = image.pixels().iter().filter(|p| {
                    let [r, g, b, a] = p.to_array();
                    let luma = (3 * u16::from(r) + 6 * u16::from(g) + u16::from(b)) / 10;
                    a > 200 && if dark { luma > 92 } else { luma < 192 }
                });
                assert!(visible.count() > 32, "{} (dark={dark})", logo.name);
                let corner = image[(0, 0)];
                assert!(image.pixels().iter().any(|&p| p != corner), "{}", logo.name);
            }
        }
    }

    #[test]
    fn fallback_emblems_are_stable_and_include_the_account() {
        let a = fallback("a/未命名", false);
        assert!(a == fallback("a/未命名", false));
        assert!(a != fallback("b/未命名", false));
        assert!(a != fallback("a/未命名", true));
        assert!(a.pixels().iter().any(|p| p.a() == 255));
        assert!(a.pixels().iter().any(|p| p.a() == 0));
    }

    #[test]
    fn model_variants_share_textures_but_not_different_marks_sizes_or_palettes() {
        let ctx = egui::Context::default();
        let output = ctx.run_ui(Default::default(), |ui| {
            let get = |name, px, dark| texture(ui.ctx(), name, px, dark);
            let first = get("opencode-go/claude-sonnet-4", 18, false);
            assert_eq!(first, get("claude-opus-4", 18, false));
            assert_ne!(first, get("Anthropic", 18, false));
            assert_ne!(first, get("claude", 36, false));
            assert_ne!(first, get("claude", 18, true));
        });
        output.drop_without_applying_deltas();
    }
}
