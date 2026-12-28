//! Settings > Data providers: connect scholarly discovery services with
//! dedicated API keys. Typed keys stay masked, are never read back for
//! display, and are cleared when the page is left. Connection checks run
//! only after an explicit click on a disclosure that names the provider
//! endpoint; results are applied through a channel off the UI thread.

use crate::{
    desk::Desk,
    flow::scholar::{Platform, Status},
    ui::kit::{self, icons},
};
use egui::{Align, Button, Frame, Layout, Margin, ScrollArea, TextEdit, Ui};
use rd_core::{tr, trf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pending {
    Verify,
    Test,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BusyKind {
    Connect,
    Test,
    Disconnect,
}

struct Busy {
    platform: Platform,
    kind: BusyKind,
    /// Accounts revision at launch. `test()` never moves it, so for a test
    /// receipt a mismatch means an unrelated connect, disconnect or
    /// local-only change landed during the flight. Connect and disconnect
    /// move it by their own commit and are exempt from the check.
    revision: u64,
    rx: Receiver<Result<Status, String>>,
}

/// Transient form state for the providers page. Holds no saved credential:
/// saved keys live only behind the provider gateway in `Desk::scholars`.
#[derive(Default)]
pub(crate) struct State {
    secrets: [String; 3],
    connecting: Option<Platform>,
    pending: Option<(Platform, Pending)>,
    confirm_disconnect: Option<Platform>,
    busy: Option<Busy>,
    messages: [Option<(bool, String)>; 3],
    top_error: Option<String>,
}

impl State {
    /// Zero candidate input and pending prompts on page change or settings
    /// close. The in-flight operation is deliberately kept — busy slot and
    /// receiver included — because a blocking connect/test/disconnect
    /// cannot be cancelled once sent: dropping the slot would re-enable
    /// Connect/Test/Disconnect and the local-only toggle while the worker
    /// is still committing, letting a second operation race the first.
    /// Secrets and confirmations never survive leaving; secret-free state
    /// (outcome messages, the saved-configuration error) does, and the
    /// kept receipt is applied, revision-guarded for tests, when the page
    /// is shown again.
    pub(crate) fn leave_page(&mut self) {
        for secret in &mut self.secrets {
            *secret = String::new();
        }
        self.connecting = None;
        self.pending = None;
        self.confirm_disconnect = None;
    }
}

fn idx(platform: Platform) -> usize {
    match platform {
        Platform::OpenAlex => 0,
        Platform::SemanticScholar => 1,
        Platform::Zotero => 2,
    }
}

/// A verification request needs a typed key, no other operation in flight,
/// and online discovery allowed.
fn can_verify(secret: &str, busy: bool, local_only: bool) -> bool {
    !secret.trim().is_empty() && !busy && !local_only
}

/// A connection test needs a saved key and the same quiet, online state.
fn can_test(status: &Status, busy: bool, local_only: bool) -> bool {
    status.connected && !busy && !local_only
}

/// Honest one-line state. `connected` means configured, not validated, so
/// an unverified saved key never reads as a working connection.
fn status_text(platform: Platform, status: &Status) -> String {
    if !status.connected {
        return match platform {
            Platform::Zotero => tr!("No key saved. Key required.", "未存密钥。需要密钥。").into(),
            _ => tr!(
                "No key saved. Guest Library search when online.",
                "未存密钥。在线时可使用访客文献搜索。"
            )
            .into(),
        };
    }
    let head = match (status.verified, status.session_only) {
        (true, true) => tr!(
            "Connected and verified · session only",
            "已连接并验证 · 仅本次会话"
        ),
        (true, false) => tr!("Connected and verified", "已连接并验证"),
        (false, true) => tr!(
            "Key saved for this session only (not verified yet)",
            "密钥仅保存在本次会话（尚未验证）"
        ),
        (false, false) => tr!(
            "Key saved locally (not verified yet)",
            "密钥已保存在本机（尚未验证）"
        ),
    };
    match status.account.as_deref().filter(|a| !a.is_empty()) {
        Some(account) => trf!("{head} · {account}", "{head} · {account}"),
        None => head.into(),
    }
}

/// Short neutral header chip. Never "Signed in": configured, verified and
/// session-only stay distinct, and a paused (local-only) zero state says so.
fn state_chip(status: &Status, local_only: bool) -> &'static str {
    if !status.connected {
        return if local_only {
            tr!("No key · Paused", "未存密钥·已暂停")
        } else {
            tr!("No key", "未存密钥")
        };
    }
    match (status.verified, status.session_only) {
        (true, true) => tr!("Verified · session only", "已验证·仅会话"),
        (true, false) => tr!("Verified", "已验证"),
        (false, true) => tr!("Key saved · session only", "已存密钥·仅会话"),
        (false, false) => tr!("Key saved", "已存密钥"),
    }
}

/// Status shown while a replacement connect or a disconnect is in flight.
/// The previous key's verified/account claim must not be printed during
/// that work: for a replacement it describes the credential being
/// replaced, and for a removal it claims connected while removal runs.
fn in_progress_text(kind: BusyKind, connected: bool) -> &'static str {
    match kind {
        BusyKind::Disconnect => tr!(
            "Disconnecting — removing the saved key from this device.",
            "正在断开——正在从本设备移除已保存的密钥。"
        ),
        BusyKind::Connect if connected => tr!(
            "Connecting — the previous key stays in effect until the new key verifies.",
            "正在连接——新密钥验证通过前仍使用原密钥。"
        ),
        _ => tr!("Connecting…", "正在连接…"),
    }
}

/// Only a fixed official HTTPS page may be opened, and only on click.
/// The provider supplies the address; this guard keeps it that way.
fn safe_account_url(url: &str) -> Option<&str> {
    let url = url.trim();
    let rest = url.strip_prefix("https://")?;
    if rest.is_empty()
        || url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return None;
    }
    let authority = rest.split('/').next()?;
    if authority.is_empty() || authority.contains('@') || authority.contains(':') {
        return None;
    }
    Some(url)
}

fn begin(
    ui: &Ui,
    cx: &Desk,
    state: &mut State,
    platform: Platform,
    kind: BusyKind,
    secret: Option<String>,
) {
    let accounts = cx.scholars.clone();
    let revision = accounts.revision();
    let (tx, rx) = mpsc::channel();
    let repaint = ui.ctx().clone();
    cx.runtime.spawn_blocking(move || {
        let result = match kind {
            BusyKind::Connect => accounts.connect(platform, secret.unwrap_or_default()),
            BusyKind::Test => accounts.test(platform),
            BusyKind::Disconnect => accounts
                .disconnect(platform)
                .map(|()| accounts.status(platform)),
        };
        let _ = tx.send(result.map_err(|error| error.to_string()));
        repaint.request_repaint();
    });
    state.busy = Some(Busy {
        platform,
        kind,
        revision,
        rx,
    });
}

/// Apply a finished operation, showing its actual outcome. A test receipt
/// is dropped when the Accounts revision moved during the flight: `test()`
/// never moves it itself (even when it records a verified flip or finds a
/// saved key gone), so a mismatch is an unrelated connect, disconnect or
/// local-only change. Connect and disconnect receipts are accepted
/// regardless — their revision movement is their own commit — and the
/// card re-reads live status on the next frame either way.
fn poll(cx: &Desk, state: &mut State) {
    let Some(busy) = state.busy.as_ref() else {
        return;
    };
    match busy.rx.try_recv() {
        Err(TryRecvError::Empty) => {}
        Err(TryRecvError::Disconnected) => {
            let busy = state.busy.take().expect("busy checked above");
            state.messages[idx(busy.platform)] = Some((
                false,
                tr!(
                    "The connection check did not complete. Try again.",
                    "连接检查未完成，请重试。"
                )
                .into(),
            ));
        }
        Ok(result) => {
            let busy = state.busy.take().expect("busy checked above");
            if busy.kind == BusyKind::Test && cx.scholars.revision() != busy.revision {
                return;
            }
            let name = busy.platform.name();
            let outcome = match result {
                Ok(status) => {
                    let text = match busy.kind {
                        BusyKind::Connect if status.verified => {
                            trf!("{name} is connected and verified.", "{name} 已连接并验证。")
                        }
                        BusyKind::Connect if busy.platform == Platform::SemanticScholar => tr!(
                            "Semantic Scholar accepted this key, but a public response does not prove authenticated access. Treat it as saved, not verified.",
                            "Semantic Scholar 已接受此密钥，但公开响应不能证明已通过身份验证。请视为已保存、未验证。"
                        )
                        .into(),
                        BusyKind::Connect => trf!(
                            "Key saved for {name}, but not verified. Use Test connection.",
                            "{name} 密钥已保存，但尚未验证。请使用测试连接。"
                        ),
                        BusyKind::Test if status.verified => {
                            trf!("{name} connection verified.", "{name} 连接已验证。")
                        }
                        BusyKind::Test if !status.connected => trf!(
                            "{name} is no longer connected. Reconnect with a key.",
                            "{name} 已断开连接，请重新连接密钥。"
                        ),
                        BusyKind::Test if busy.platform == Platform::SemanticScholar => tr!(
                            "Semantic Scholar responded successfully, but that public response does not prove authenticated access.",
                            "Semantic Scholar 已成功响应，但该公开响应不能证明已通过身份验证。"
                        )
                        .into(),
                        BusyKind::Test => trf!(
                            "Key saved for {name}, but the service did not verify it.",
                            "{name} 密钥已保存，但服务未确认其有效性。"
                        ),
                        BusyKind::Disconnect => trf!(
                            "{name} key removed from this device.",
                            "{name} 密钥已从本设备移除。"
                        ),
                    };
                    let text = if status.session_only && busy.kind != BusyKind::Disconnect {
                        format!(
                            "{text} {}",
                            tr!("Saved for this session only.", "仅保存在本次会话。")
                        )
                    } else {
                        text
                    };
                    (true, text)
                }
                Err(error) => (false, error),
            };
            state.messages[idx(busy.platform)] = Some(outcome);
        }
    }
}

pub(crate) fn show(ui: &mut Ui, cx: &mut Desk, state: &mut State) {
    poll(cx, state);
    ScrollArea::vertical()
        .id_salt("settings-providers")
        .auto_shrink([false, true])
        .min_scrolled_height(0.)
        .show(ui, |ui| {
            super::page_title(ui, super::Page::Providers.label());
            let mut local_only = cx.scholars.local_only();
            ui.add_enabled_ui(state.busy.is_none(), |ui| {
                if ui
                    .checkbox(
                        &mut local_only,
                        kit::emphasis(tr!("Local-only discovery", "仅本地发现"), 14.),
                    )
                    .changed()
                    && local_only != cx.scholars.local_only()
                {
                    state.pending = None;
                    state.confirm_disconnect = None;
                    match cx.scholars.set_local_only(local_only) {
                        Ok(()) => {
                            state.messages = [None, None, None];
                            state.top_error = None;
                        }
                        Err(error) => state.top_error = Some(error.to_string()),
                    }
                }
            });
            kit::muted(
                ui,
                tr!(
                    "On: no discovery or provider requests from this device. DOI lookup, model providers and extensions keep their own settings.",
                    "开启后，本设备不发送发现或服务商请求。DOI 查询、模型服务与扩展仍用各自设置。"
                ),
            );
            if cx.scholars.local_only() {
                kit::muted(
                    ui,
                    tr!(
                        "Online discovery is paused on this device. Turn this off to connect or test a provider.",
                        "本设备的在线发现已暂停。关闭此项即可连接或测试服务商。"
                    ),
                );
            }
            if let Some(error) = state.top_error.as_deref() {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    trf!("Not saved: {error}", "未保存：{error}"),
                );
            }
            ui.add_space(8.);
            for platform in Platform::ALL {
                card(ui, cx, state, platform);
                ui.add_space(8.);
            }
        });
}

fn card(ui: &mut Ui, cx: &mut Desk, state: &mut State, platform: Platform) {
    let status = cx.scholars.status(platform);
    let local_only = cx.scholars.local_only();
    let any_busy = state.busy.is_some();
    let busy_kind = state
        .busy
        .as_ref()
        .filter(|busy| busy.platform == platform)
        .map(|busy| busy.kind);
    let at = idx(platform);
    let mut start_connect = false;
    let mut start_test = false;
    let mut start_disconnect = false;
    Frame::NONE
        .fill(ui.visuals().faint_bg_color)
        .corner_radius(8)
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let replacing = matches!(
                busy_kind,
                Some(BusyKind::Connect | BusyKind::Disconnect)
            );
            let chip: &str = if replacing {
                match busy_kind.expect("replacing implies busy") {
                    BusyKind::Disconnect => tr!("Disconnecting…", "正在断开…"),
                    _ => tr!("Connecting…", "正在连接…"),
                }
            } else {
                state_chip(&status, local_only)
            };
            ui.horizontal(|ui| {
                ui.label(kit::emphasis(platform.name(), 15.));
                ui.weak(platform.host());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    Frame::NONE
                        .fill(ui.visuals().window_fill)
                        .stroke(ui.visuals().window_stroke)
                        .corner_radius(8)
                        .inner_margin(Margin::symmetric(8, 3))
                        .show(ui, |ui| {
                            ui.label(egui::RichText::new(chip).small());
                        });
                });
            });
            let status_line = if replacing {
                in_progress_text(busy_kind.expect("replacing implies busy"), status.connected)
                    .to_string()
            } else {
                status_text(platform, &status)
            };
            ui.add(egui::Label::new(status_line).wrap());
            if busy_kind.is_none()
                && let Some((ok, text)) = state.messages[at].clone()
            {
                if ok {
                    ui.label(text);
                } else {
                    ui.colored_label(ui.visuals().error_fg_color, text);
                }
            }
            if let Some(kind) = busy_kind {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.weak(match kind {
                        BusyKind::Connect => tr!("Verifying…", "正在验证…"),
                        BusyKind::Test => tr!("Testing connection…", "正在测试连接…"),
                        BusyKind::Disconnect => tr!("Disconnecting…", "正在断开…"),
                    });
                });
            } else {
                ui.horizontal_wrapped(|ui| {
                    let connect_label = if status.connected {
                        tr!("Replace key", "更换密钥")
                    } else {
                        tr!("Connect with key", "密钥连接")
                    };
                    let connect = ui
                        .add_enabled_ui(!any_busy && !local_only, |ui| {
                            ui.add(
                                Button::new((
                                    kit::icon(icons::KEY),
                                    kit::row_text(connect_label),
                                ))
                                .min_size(egui::vec2(0., 30.)),
                            )
                            .accessible_name(connect_label)
                        })
                        .inner;
                    let connect = connect.on_disabled_hover_text(tr!(
                        "Turn off Local-only discovery above to connect.",
                        "请先关闭上方的“仅本地发现”再连接。"
                    ));
                    if connect.clicked() {
                        state.connecting = Some(platform);
                        state.pending = None;
                        state.confirm_disconnect = None;
                    }
                    if status.connected
                        && ui
                            .add_enabled_ui(
                                can_test(&status, any_busy, local_only),
                                |ui| {
                                    kit::action(
                                        ui,
                                        icons::ARROWS_CLOCKWISE,
                                        tr!("Test", "测试"),
                                    )
                                },
                            )
                            .inner
                            .clicked()
                    {
                        state.pending = Some((platform, Pending::Test));
                        state.confirm_disconnect = None;
                    }
                    if status.connected
                        && ui
                            .add_enabled_ui(!any_busy, |ui| {
                                kit::action(ui, icons::TRASH, tr!("Disconnect", "断开"))
                            })
                            .inner
                            .clicked()
                    {
                        state.confirm_disconnect = Some(platform);
                        state.pending = None;
                    }
                });
                // The right-to-left row is wrapped in a horizontal scope so
                // it takes only its own height; a bare RTL layout in a
                // vertical parent would claim all remaining height and
                // push the connect form below the scroll viewport.
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add_enabled_ui(
                                safe_account_url(platform.account_url()).is_some(),
                                |ui| kit::action(ui, icons::LINK, tr!("Open account page", "账户页")),
                            )
                            .inner
                            .clicked()
                            && let Some(url) = safe_account_url(platform.account_url())
                        {
                            ui.ctx()
                                .open_url(egui::OpenUrl::new_tab(url.to_string()));
                        }
                    });
                });
            }
            if state.confirm_disconnect == Some(platform) {
                ui.separator();
                let name = platform.name();
                ui.add(
                    egui::Label::new(trf!(
                        "Remove the saved key for {name} from this device? Only the local credential is deleted; your provider account is unchanged.",
                        "从本设备移除 {name} 已保存的密钥？仅删除本机凭据，服务商账号不受影响。"
                    ))
                    .wrap(),
                );
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled_ui(!any_busy, |ui| {
                            kit::action(ui, icons::TRASH, tr!("Remove locally", "在本机移除"))
                        })
                        .inner
                        .clicked()
                    {
                        start_disconnect = true;
                    }
                    if kit::action(ui, icons::X, tr!("Keep key", "保留密钥")).clicked() {
                        state.confirm_disconnect = None;
                    }
                });
            }
            if state.connecting == Some(platform) {
                ui.separator();
                ui.label(kit::emphasis(tr!("API key", "访问密钥"), 14.));
                kit::muted(
                    ui,
                    tr!(
                        "Paste the dedicated API key from your provider account — not your account password or a browser cookie. Saved keys are stored in Windows Credential Manager (this session only if that is unavailable) and are never shown again.",
                        "请粘贴服务商账号页的专用 API 密钥——不是账号密码或浏览器 Cookie。保存的密钥存入 Windows 凭据管理器（不可用时仅本次会话），且不会再次显示。"
                    ),
                );
                let mut output = TextEdit::singleline(&mut state.secrets[at])
                    .id_salt(("scholar-key", at))
                    .password(true)
                    .hint_text(tr!("Dedicated API key (hidden)", "专用 API 密钥（不回显）"))
                    .desired_width(ui.available_width().min(340.))
                    .show(ui);
                output.state.clear_undoer();
                output.state.store(ui.ctx(), output.response.id);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled_ui(
                            can_verify(&state.secrets[at], any_busy, local_only),
                            |ui| kit::action(ui, icons::KEY, tr!("Verify & connect", "验证并连接")),
                        )
                        .inner
                        .clicked()
                    {
                        state.pending = Some((platform, Pending::Verify));
                    }
                    if kit::action(ui, icons::X, tr!("Cancel", "取消")).clicked() {
                        state.connecting = None;
                        state.secrets[at] = String::new();
                    }
                });
            }
            if let Some((_, pending)) = state.pending.filter(|(p, _)| *p == platform)
            {
                ui.separator();
                ui.label(kit::emphasis(tr!("Confirm request", "确认请求"), 14.));
                let host = platform.host();
                let purpose = match pending {
                    Pending::Verify => tr!("verify this key", "验证此密钥"),
                    Pending::Test => tr!("test this connection", "测试此连接"),
                };
                ui.add(
                    egui::Label::new(trf!(
                        "Send a small request to {host} to {purpose}? No library material is sent; it may count against your quota.",
                        "向 {host} 发送一个小请求，用于{purpose}？不发送文献资料；可能计入配额。"
                    ))
                    .wrap(),
                );
                let confirm_label = match pending {
                    Pending::Verify => tr!("Verify & connect", "验证并连接"),
                    Pending::Test => tr!("Send test request", "发送测试请求"),
                };
                let ready = match pending {
                    Pending::Verify => can_verify(&state.secrets[at], any_busy, local_only),
                    Pending::Test => can_test(&status, any_busy, local_only),
                };
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled_ui(ready, |ui| kit::primary(ui, icons::CHECK, confirm_label))
                        .inner
                        .clicked()
                    {
                        match pending {
                            Pending::Verify => start_connect = true,
                            Pending::Test => start_test = true,
                        }
                    }
                    if kit::action(ui, icons::X, tr!("Cancel", "取消")).clicked() {
                        state.pending = None;
                    }
                });
            }
        });
    if start_connect {
        state.pending = None;
        state.connecting = None;
        let secret = std::mem::take(&mut state.secrets[at]).trim().to_string();
        begin(ui, cx, state, platform, BusyKind::Connect, Some(secret));
    } else if start_test {
        state.pending = None;
        begin(ui, cx, state, platform, BusyKind::Test, None);
    }
    if start_disconnect {
        state.confirm_disconnect = None;
        begin(ui, cx, state, platform, BusyKind::Disconnect, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, RawInput, Rect, Vec2};
    use rd_core::Language;

    fn busy(
        cx: &Desk,
        platform: Platform,
        kind: BusyKind,
        rx: Receiver<Result<Status, String>>,
    ) -> Busy {
        Busy {
            platform,
            kind,
            revision: cx.scholars.revision(),
            rx,
        }
    }

    fn desk() -> (tempfile::TempDir, Desk, tokio::runtime::Runtime) {
        let dir = tempfile::Builder::new()
            .prefix("rd-providers-")
            .tempdir()
            .unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let cx = Desk::new(
            rd_store::Store::open(dir.path()).unwrap(),
            runtime.handle().clone(),
        )
        .unwrap();
        (dir, cx, runtime)
    }

    fn texts(ctx: &Context, size: Vec2, render: impl FnMut(&mut Ui)) -> String {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
            ..Default::default()
        };
        let output = ctx.run_ui(input, render);
        let mut text = String::new();
        for shape in &output.shapes {
            if let egui::Shape::Text(t) = &shape.shape {
                text.push_str(t.galley.text());
                text.push('\n');
            }
        }
        output.drop_without_applying_deltas();
        text
    }

    #[test]
    fn zero_state_cards_never_claim_a_connection() {
        Language::English.activate();
        let empty = Status::default();
        for platform in [Platform::OpenAlex, Platform::SemanticScholar] {
            let line = status_text(platform, &empty);
            assert!(line.contains("No key saved"), "{line}");
            assert!(line.contains("Guest Library search when online"), "{line}");
            assert!(!line.contains("Connected"), "{line}");
        }
        let zotero = status_text(Platform::Zotero, &empty);
        assert!(zotero.contains("Key required"), "{zotero}");
        let saved = Status {
            connected: true,
            ..Status::default()
        };
        assert!(
            status_text(Platform::OpenAlex, &saved).contains("not verified yet"),
            "a saved key must not read as verified"
        );
    }

    #[test]
    fn state_chip_stays_neutral_and_distinguishes_verification() {
        Language::English.activate();
        let empty = Status::default();
        assert_eq!(state_chip(&empty, true), "No key · Paused");
        assert_eq!(state_chip(&empty, false), "No key");
        let saved = Status {
            connected: true,
            ..Status::default()
        };
        assert_eq!(state_chip(&saved, false), "Key saved");
        let session = Status {
            connected: true,
            session_only: true,
            ..Status::default()
        };
        assert_eq!(state_chip(&session, false), "Key saved · session only");
        let verified = Status {
            connected: true,
            verified: true,
            ..Status::default()
        };
        assert_eq!(state_chip(&verified, false), "Verified");
        let verified_session = Status {
            session_only: true,
            ..verified.clone()
        };
        assert_eq!(
            state_chip(&verified_session, false),
            "Verified · session only"
        );
        for chip in [
            state_chip(&empty, true),
            state_chip(&empty, false),
            state_chip(&saved, false),
            state_chip(&session, false),
            state_chip(&verified, false),
            state_chip(&verified_session, false),
        ] {
            assert!(!chip.contains("Signed in"), "{chip}");
        }
    }

    #[test]
    fn controls_require_a_key_a_saved_connection_and_online_discovery() {
        let saved = Status {
            connected: true,
            ..Status::default()
        };
        let missing = Status::default();
        assert!(!can_verify("", false, false));
        assert!(!can_verify("  \n", false, false));
        assert!(can_verify("sk-test", false, false));
        assert!(!can_verify("sk-test", true, false));
        assert!(!can_verify("sk-test", false, true));
        assert!(can_test(&saved, false, false));
        assert!(!can_test(&missing, false, false));
        assert!(!can_test(&saved, true, false));
        assert!(!can_test(&saved, false, true));
    }

    #[test]
    fn masked_zero_state_page_at_720x480_sends_nothing_without_a_click() {
        // Default state: local-only on, no key, no connect form opened.
        // Rendering alone must start nothing.
        Language::English.activate();
        let (_dir, mut cx, _runtime) = desk();
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        let mut state = State::default();
        assert!(cx.scholars.local_only(), "a fresh profile stays local-only");
        let text = texts(&ctx, egui::vec2(720., 480.), |ui| {
            show(ui, &mut cx, &mut state)
        });
        for label in [
            "Data providers",
            "Local-only discovery",
            "Online discovery is paused on this device. Turn this off to connect or test a provider.",
            "OpenAlex",
            "No key · Paused",
            "Open account page",
            "Connect with key",
        ] {
            assert!(text.contains(label), "missing {label:?} in:\n{text}");
        }
        // The legitimate zero-state status is painted for OpenAlex.
        let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            normalized.contains("No key saved. Guest Library search when online."),
            "zero-state status not painted:\n{text}"
        );
        assert!(state.busy.is_none(), "rendering alone started work");
        assert!(state.pending.is_none(), "rendering alone requested a send");
        assert!(!cx.scholars.status(Platform::OpenAlex).connected);
    }

    #[test]
    fn masked_key_field_paints_only_the_mask_glyph_when_online_enabled() {
        // Form state, reachable only with local-only off (test-only here;
        // nothing is submitted). The typed key must paint as mask glyphs
        // inside a visible API key field — never as raw text.
        Language::English.activate();
        let (_dir, mut cx, _runtime) = desk();
        cx.scholars.set_local_only(false).unwrap();
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        let mut state = State {
            secrets: ["sk-very-secret-value".into(), String::new(), String::new()],
            connecting: Some(Platform::OpenAlex),
            ..State::default()
        };
        let text = texts(&ctx, egui::vec2(720., 480.), |ui| {
            show(ui, &mut cx, &mut state)
        });
        assert!(
            text.lines().any(|line| line.trim() == "API key"),
            "the API key field label was not painted:\n{text}"
        );
        assert!(
            text.lines().any(|line| line.trim() == "No key"),
            "the online zero-state chip was not painted:\n{text}"
        );
        assert!(
            !text.contains("sk-very-secret-value"),
            "the typed key must never be painted"
        );
        assert!(
            text.contains('\u{2022}'),
            "the password mask glyph was not painted:\n{text}"
        );
        assert!(
            !text.contains("Dedicated API key (hidden)"),
            "the empty-field hint must not paint over a typed key"
        );
        // In the appropriate empty state the hint itself is painted. A
        // fresh context is used so no prior TextEditState buffer wins over
        // the cleared string.
        state.secrets[0].clear();
        let empty_ctx = Context::default();
        crate::ui::theme::install(&empty_ctx);
        let empty_text = texts(&empty_ctx, egui::vec2(720., 480.), |ui| {
            show(ui, &mut cx, &mut state)
        });
        assert!(
            empty_text.contains("Dedicated API key (hidden)"),
            "empty-field hint not painted:\n{empty_text}"
        );
        assert!(state.busy.is_none(), "rendering alone started work");
        assert!(state.pending.is_none(), "rendering alone requested a send");
        assert!(!cx.scholars.status(Platform::OpenAlex).connected);
    }

    #[test]
    fn leaving_the_page_keeps_the_flight_but_zeroes_candidate_input() {
        Language::English.activate();
        let (_dir, cx, _runtime) = desk();
        let (tx, rx) = mpsc::channel();
        let mut state = State {
            secrets: ["a-secret".into(), "b-secret".into(), "c-secret".into()],
            connecting: Some(Platform::OpenAlex),
            pending: Some((Platform::OpenAlex, Pending::Verify)),
            confirm_disconnect: Some(Platform::OpenAlex),
            busy: Some(busy(&cx, Platform::OpenAlex, BusyKind::Test, rx)),
            messages: [Some((true, "done".into())), None, None],
            top_error: Some("nope".into()),
        };
        state.leave_page();
        // Candidate input and prompts never survive leaving.
        assert!(state.secrets.iter().all(|s| s.is_empty()));
        assert!(state.connecting.is_none());
        assert!(state.pending.is_none());
        assert!(state.confirm_disconnect.is_none());
        // Secret-free state is preserved.
        assert_eq!(state.messages[0], Some((true, "done".to_string())));
        assert_eq!(state.top_error.as_deref(), Some("nope"));
        // The flight is kept: a blocking operation that was already sent
        // cannot be cancelled, so its slot and receiver stay alive and
        // single-flight keeps every conflicting control disabled until
        // the receipt is applied on return. This test does not claim the
        // sent traffic stops.
        assert!(state.busy.is_some());
        tx.send(Ok(Status {
            connected: true,
            verified: true,
            ..Status::default()
        }))
        .unwrap();
        poll(&cx, &mut state);
        assert!(state.busy.is_none());
        let (ok, text) = state.messages[0].clone().unwrap();
        assert!(ok);
        assert!(text.contains("verified"), "{text}");
    }

    #[test]
    fn stale_test_result_is_discarded_after_a_mode_change() {
        Language::English.activate();
        let (_dir, cx, _runtime) = desk();
        let mut state = State::default();
        let (tx, rx) = mpsc::channel();
        state.busy = Some(busy(&cx, Platform::OpenAlex, BusyKind::Test, rx));
        cx.scholars
            .set_local_only(!cx.scholars.local_only())
            .unwrap();
        tx.send(Ok(Status {
            connected: true,
            verified: true,
            ..Status::default()
        }))
        .unwrap();
        poll(&cx, &mut state);
        assert!(state.busy.is_none());
        assert!(
            state.messages[idx(Platform::OpenAlex)].is_none(),
            "a result from before the mode change must not be applied"
        );
    }

    #[test]
    fn fresh_test_result_is_applied() {
        Language::English.activate();
        let (_dir, cx, _runtime) = desk();
        let mut state = State::default();
        let (tx, rx) = mpsc::channel();
        state.busy = Some(busy(&cx, Platform::OpenAlex, BusyKind::Test, rx));
        tx.send(Ok(Status {
            connected: true,
            verified: true,
            ..Status::default()
        }))
        .unwrap();
        poll(&cx, &mut state);
        let (ok, text) = state.messages[idx(Platform::OpenAlex)].clone().unwrap();
        assert!(ok);
        assert!(text.contains("verified"), "{text}");
    }

    #[test]
    fn semantic_scholar_public_success_reads_accepted_but_unverified() {
        Language::English.activate();
        let (_dir, cx, _runtime) = desk();
        let mut state = State::default();
        let (tx, rx) = mpsc::channel();
        state.busy = Some(busy(&cx, Platform::SemanticScholar, BusyKind::Test, rx));
        tx.send(Ok(Status {
            connected: true,
            verified: false,
            session_only: true,
            ..Status::default()
        }))
        .unwrap();
        poll(&cx, &mut state);
        let (ok, text) = state.messages[idx(Platform::SemanticScholar)]
            .clone()
            .unwrap();
        assert!(ok);
        assert!(
            text.contains("does not prove authenticated access"),
            "{text}"
        );
        assert!(text.contains("Saved for this session only"), "{text}");
        assert!(!text.contains("Use Test"), "{text}");
    }

    #[test]
    fn account_page_opening_requires_a_fixed_https_page() {
        assert_eq!(
            safe_account_url("https://openalex.org/settings/api"),
            Some("https://openalex.org/settings/api")
        );
        for bad in [
            "http://openalex.org/settings/api",
            "https://user@openalex.org/settings/api",
            "https://openalex.org:bad/settings",
            "https://openalex.org/set tings",
            "javascript:alert(1)",
            "",
        ] {
            assert_eq!(safe_account_url(bad), None, "{bad}");
        }
    }
}
