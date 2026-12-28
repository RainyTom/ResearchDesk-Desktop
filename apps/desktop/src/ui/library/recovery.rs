use super::*;
use egui::{Context, Ui};
use rd_core::{tr, trf};
use crate::flow::library::recovery::{self as disk, Report, Restored};
use std::{sync::{Arc, atomic::{AtomicBool, AtomicUsize, Ordering}}, time::Duration};

use tokio::sync::oneshot;

enum Done { Scanned(rd_core::Result<Report>), Restored(Restored) }

struct Worker {
    stop:Arc<AtomicBool>,
    progress:Arc<AtomicUsize>,
    result:oneshot::Receiver<Done>,
    restoring:bool,
}
impl Drop for Worker {
    fn drop(&mut self) {self.stop.store(true,Ordering::Relaxed);}
}
impl Worker {
    fn launch(cx:&Desk,ctx:&Context,restoring:bool,work:impl FnOnce(&AtomicBool,&AtomicUsize)->Done+Send+'static) -> Self {
        let (tx,result) = oneshot::channel();
        let stop=Arc::new(AtomicBool::new(false));
        let progress=Arc::new(AtomicUsize::new(0));
        let worker=Self {stop:stop.clone(),progress:progress.clone(),result,restoring};
        let repaint=ctx.clone();
        cx.runtime.spawn_blocking(move||{
            let reply=work(&stop,&progress);
            if tx.send(reply).is_ok(){repaint.request_repaint();}
        });
        worker
    }
}

#[derive(Default)]
pub(super) struct Recovery {
    worker:Option<Worker>,
    review:Option<(Report,Vec<bool>)>,
    scope:String,
    requested:usize,
}
impl Recovery {
    pub(super) fn active(&self)->bool { self.worker.is_some() || self.review.is_some() }
}

impl Panel {
    pub(super) fn start_recovery(&mut self, ui:&mut Ui, cx:&Desk){
        if self.recovery.active() || self.missing.is_empty() {return;}
        let Some(dir)=rfd::FileDialog::new().set_title(tr!("Find original PDFs in a local folder", "在本机目录查找原始 PDF")).pick_folder() else {return};
        let missing=self.missing.clone();
        self.recovery.requested=missing.len();
        self.recovery.scope=format!("{}/library",cx.workspace_key());
        self.recovery.worker=Some(Worker::launch(cx,ui.ctx(),false,move|stop,progress|{
            Done::Scanned(disk::scan(&dir,&missing,stop,progress))
        }));
        ui.ctx().request_repaint();
    }

    pub(super) fn tick_recovery(&mut self,ctx:&Context,cx:&mut Desk) {
        let Some(worker)=self.recovery.worker.as_mut() else {return};
        let stopped=worker.stop.load(Ordering::Relaxed);
        let outcome=worker.result.try_recv();
        if matches!(outcome,Err(oneshot::error::TryRecvError::Empty)) {
            ctx.request_repaint_after(Duration::from_millis(125));
            return;
        }
        self.recovery.worker=None;
        match outcome {
            Ok(Done::Scanned(_)) if stopped => (),
            Ok(Done::Scanned(Ok(report)))=>{
                let selected=vec![true;report.found.len()];
                self.recovery.review=Some((report,selected));
            }
            Ok(Done::Restored(result))=>{
                if result.saved>0 { self.refresh(); }
                let status=if result.cancelled {tr!("Recovery stopped","恢复已停止")} else {tr!("PDF recovery","PDF 恢复")};
                cx.status(trf!("{status} · Restored: {} · Skipped: {}","{status} · 已恢复 {} 个 · 跳过 {} 个",result.saved,result.failed));
            }
            Ok(Done::Scanned(Err(_)))|Err(_)=>cx.status(tr!("Cannot scan this folder. Choose a readable local folder.","无法扫描。请选择可读且已下载到本机的文件夹。")),
        }
    }

    pub(super) fn recovery_dialog(&mut self,ctx:&Context,cx:&Desk){
        let recovery=&mut self.recovery;
        let mut accept=false;
        let mut cancel=false;
        let modal=crate::ui::approval::modal(ctx,egui::Id::unique(("recover-pdf",&recovery.scope)),true).show(ctx,|ui|{
            ui.set_width(crate::ui::approval::content_width(ctx,true));
            kit::heading(ui,icons::FILE_PDF,tr!("Restore missing PDFs","找回缺失的 PDF"));
            ui.add_space(10.);
            if let Some(worker)=&recovery.worker {
                let state=if worker.restoring {tr!("Copying verified PDFs", "正在复制已核对的原件")} else {tr!("Checking local files", "正在核对本机文件")};
                ui.horizontal_wrapped(|ui|{
                    ui.spinner();
                    ui.label(format!("{state} · {}",worker.progress.load(Ordering::Relaxed)));
                    cancel=ui.button(tr!("Stop","停止")).clicked();
                });
                return;
            }
            let Some((report,chosen))=&mut recovery.review else {return};
            let n=report.found.len();
            let left=recovery.requested.saturating_sub(n);
            let checked=report.checked;
            ui.label(trf!("PDFs scanned: {checked} · Exact matches: {n} · Still missing: {left}", "已扫描 {checked} 份 PDF · 完全一致 {n} 份 · 未找到 {left} 份"));
            if report.skipped+report.unavailable>0 {
                kit::muted(ui,&trf!("Unreadable: {} · Hidden, linked or offline: {}", "无法读取 {} 项 · 隐藏、链接或未下载 {} 项",report.skipped,report.unavailable));
            }
            if report.limited {ui.colored_label(ui.visuals().warn_fg_color,tr!("Scan limit reached. Choose a smaller folder.","达到扫描上限，请改选更小的目录。"));}
            if n==0 {ui.label(tr!("Only byte-identical copies can restore a version.","只有内容与原件完全一致的文件才能恢复。"));}
            else {
                kit::muted(ui,tr!("Copies stay local. Original files, paper details and annotations are unchanged.","仅复制到本机，不移动原件，不修改题录或批注。"));
                ui.separator();
                ui.horizontal(|ui|{
                    if ui.button(tr!("Select all","全选")).clicked(){chosen.fill(true);}
                    if ui.button(tr!("Clear selection","取消全选")).clicked(){chosen.fill(false);}
                });
                egui::ScrollArea::vertical().max_height((ctx.content_rect().height()-325.).clamp(56.,335.)).show_rows(ui,32.,n,|ui,range|{
                    for i in range {
                        let item=&report.found[i];
                        let file=item.path.file_name().unwrap_or_default().to_string_lossy();
                        let title=self.rows.get(&item.paper).and_then(|&row|self.catalog.papers.get(row)).map(|p|p.meta.title.as_str()).unwrap_or(tr!("Unavailable", "不可用"));
                        ui.push_id(item.sha,|ui|{
                            ui.horizontal(|ui|{
                                ui.add(egui::Checkbox::without_text(&mut chosen[i])).accessible_name(format!("{title} · {file}"));
                                let width=(ui.available_width()-10.).max(1.);
                                ui.add_sized([width*0.6,28.],egui::Label::new(title).truncate()).on_hover_text(title);
                                ui.add_sized([width*0.4,28.],egui::Label::new(file.as_ref()).truncate()).on_hover_ui(|ui|{
                                    ui.label(item.path.display().to_string());
                                    ui.monospace(item.sha.to_string());
                                });
                            });
                        });
                    }
                });
            }
            ui.add_space(10.);
            ui.horizontal_wrapped(|ui|{
                let count=chosen.iter().filter(|&&yes|yes).count();
                if n>0 {accept=ui.add_enabled_ui(count>0, |ui|kit::primary(ui,icons::CHECK,&trf!("Restore selected ({count})","恢复所选（{count}）"))).inner.clicked();}
                cancel=ui.button(if n==0 {tr!("Close","关闭")} else {tr!("Cancel","取消")}).clicked();
            });
        });
        if cancel || modal.should_close() {
            if let Some(worker)=&recovery.worker {worker.stop.store(true,Ordering::Relaxed);}
            else {recovery.review=None;}
        } else if accept && let Some((report,flags))=recovery.review.take() {
            let store=cx.store.clone();
            let scope=recovery.scope.clone();
            if scope!=format!("{}/library",cx.workspace_key()){return;}
            let selected:Vec<_>=report.found.into_iter().zip(flags).filter_map(|(hit,yes)|yes.then_some(hit)).collect();
            recovery.worker=Some(Worker::launch(cx,ctx,true,move|stop,progress|Done::Restored(disk::restore(&store,&scope,&selected,stop,progress))));
            ctx.request_repaint();
        }
    }
}
