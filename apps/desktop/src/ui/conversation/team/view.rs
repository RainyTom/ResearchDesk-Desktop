use super::*;
use crate::ui::{
    approval,
    conversation::rich,
    kit::{self, icons},
};
use egui::{Color32, RichText, Ui};

impl Child {
    fn badge(&self, ui: &mut Ui) {
        if self.state.live() && ui.style().animation_time > 0. {
            ui.add(egui::Spinner::new().size(12.));
        } else {
            let (icon, tone) = match self.state {
                State::Review(_) => (icons::SHIELD_CHECK, ui.visuals().hyperlink_color),
                State::Done(..) => (
                    icons::CHECK_CIRCLE,
                    if ui.visuals().dark_mode {
                        Color32::from_rgb(92, 203, 165)
                    } else {
                        Color32::from_rgb(18, 124, 99)
                    },
                ),
                State::Failed(_) => (icons::WARNING, ui.visuals().warn_fg_color),
                State::Cancelled => (icons::X, ui.visuals().weak_text_color()),
                _ => (icons::CLOCK, ui.visuals().hyperlink_color),
            };
            ui.label(kit::icon(icon).size(15.).color(tone));
        }
        ui.label(kit::emphasis(self.role.name(), 13.));
        ui.label(RichText::new(self.state.label()).weak().size(12.5));
        if let Some(ms) = self.age() {
            ui.label(RichText::new(format!("{:.1} s", ms as f64 / 1000.)).monospace().weak().size(12.));
            if self.state.live() {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
            }
        }
    }
    fn info(&self, ui: &mut Ui) {
        if !self.model.is_empty() {
            kit::muted(ui, &self.model);
        }
        if let State::Done(_, details) = &self.state
            && let Some(m) = details.metrics()
        {
            ui.horizontal_wrapped(|ui| {
                if let Some(n) = m.input {
                    kit::muted(ui, &trf!("Input {n}", "输入 {n}"));
                }
                if let Some(n) = m.output {
                    kit::muted(ui, &trf!("Output {n}", "输出 {n}"));
                }
                if let Some((rate, _)) = m.rate() {
                    kit::muted(ui, &format!("{rate:.1} tok/s"));
                }
            });
        }
    }
}

impl Crew {
    pub(crate) fn running(&self) -> usize {
        self.jobs.iter().filter(|j| j.state.live()).count()
    }
    /// The footer never approves a request. It can locate or cancel an actual child.
    pub(crate) fn overview(&mut self, ui: &mut Ui) -> Option<usize> {
        let mut cancel = None;
        let mut jump = None;
        if self.jobs.is_empty() {
            kit::muted(
                ui,
                tr!(
                    "No peer reviews in this chat. Use the review action below an answer.",
                    "当前没有子代理。可在回答下方发起独立复核。"
                ),
            );
        }
        for job in self.jobs.iter().rev() {
            ui.push_id(job.id, |ui| {
                ui.separator();
                ui.horizontal_wrapped(|ui| job.badge(ui));
                job.info(ui);
                ui.horizontal_wrapped(|ui| {
                    if ui.link(trf!("Go to turn {}", "查看第 {} 轮", job.turn + 1)).clicked() {
                        jump = Some(job.turn);
                        ui.close();
                    }
                    if job.state.open()
                        && kit::action(ui, icons::STOP, tr!("Stop review", "停止复核")).clicked()
                    {
                        cancel = Some(job.id);
                    }
                });
            });
        }
        if let Some(id) = cancel {
            self.cancel(id);
        }
        jump
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, cx: &Desk, subject: Subject<'_>, allow_new: bool) {
        let mut start = None;
        let mut cancel = None;
        if allow_new && !self.jobs.iter().any(|j| j.turn == subject.turn && j.state.open()) {
            let label = tr!("Independent review", "独立复核");
            let button = ui
                .add(
                    egui::Button::new((
                        kit::icon(icons::USERS).weak().size(15.),
                        RichText::new(label).size(12.5).weak(),
                    ))
                    .frame_when_inactive(false)
                    .gap(4.),
                )
                .accessible_name(label)
                .on_hover_text(tr!(
                    "Review the visible question and answer separately. Nothing is sent yet.",
                    "单独复核本轮可见问答。核对前不会发送。"
                ));
            egui::Popup::menu(&button).show(|ui| {
                ui.set_width(214.);
                for role in [Role::Audit, Role::Counter] {
                    if kit::action(ui, icons::USER, role.name()).clicked() {
                        start = Some(role);
                        ui.close();
                    }
                }
            });
        }
        for job in self.jobs.iter_mut().filter(|j| j.turn == subject.turn) {
            ui.push_id(job.id,|ui|{
                ui.add_space(4.);
                ui.horizontal_wrapped(|ui|{
                    job.badge(ui);
                    if job.state.live() && kit::tool(ui,icons::STOP,tr!("Stop review", "停止复核")).clicked(){cancel=Some(job.id);}
                });
                job.info(ui);
                match &job.state {
                    State::Review(packet)=>{
                        kit::muted(ui,tr!("Separate call · Only this question and answer, no original files or earlier turns.",
                            "独立请求 · 仅此轮问答，不附原文件及其他对话。"));
                        let answer=approval::chat_review(ui,&packet.effect,packet.prompt(),packet.methods());
                        match answer {
                            Some(Decision::Reject)=>cancel=Some(job.id),
                            Some(Decision::Approve)=>if let Err(e)=job.approve(ui.ctx(),cx,subject.route){job.set(State::Failed(e.to_string()));},
                            None=>(),
                        }
                    }
                    State::Done(reply,_)=>{
                        egui::CollapsingHeader::new(tr!("Review notes", "复核意见")).id_salt("independent-opinion").default_open(true).show(ui,|ui|{
                            rich::answer(ui,reply);
                            kit::muted(ui,tr!("A second opinion, not verified evidence.","仅为独立意见，不作为已核实证据。"));
                        });
                    }
                    State::Failed(message)=>{ui.colored_label(ui.visuals().error_fg_color,message);}
                    _=>(),
                }
            });
        }
        if let Some(id) = cancel {
            self.cancel(id);
        }
        if let Some(role) = start {
            self.start(ui.ctx(), cx, subject, role);
        }
    }
}
