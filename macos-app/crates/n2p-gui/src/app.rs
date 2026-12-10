//! 主視窗。

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui::{self, Color32, RichText};
use n2p_image::models::{ModelFile, ModelState, Purpose};
#[cfg(target_os = "macos")]
use objc2_app_kit::NSWorkspace;
#[cfg(target_os = "macos")]
use objc2_foundation::{NSArray, NSFileManager, NSString, NSURL};

use crate::debug::DebugHooks;
use crate::i18n::Language;
use crate::model::{self, Job, OutputMode, Plan, Settings};
use crate::worker::{self, Event, Outcome};

const WARN: Color32 = Color32::from_rgb(0xC0, 0x7A, 0x00);
const ERROR: Color32 = Color32::from_rgb(0xC0, 0x30, 0x30);
const OK: Color32 = Color32::from_rgb(0x2E, 0x8B, 0x57);

/// 佇列中一個工作的狀態。
enum Status {
    Waiting,
    Running(model::JobProgress),
    Done {
        text_boxes: usize,
        pictures: usize,
        /// NB3 報告（`model::nb3_report_lines`）；沒用 NB3 時是空的。
        nb3_report: Vec<String>,
    },
    Skipped(Plan),
    Failed(String),
    Cancelled,
}

struct Row {
    job: Job,
    status: Status,
    /// 這份工作會送頁面到 NB3。
    nb3: bool,
}

pub struct App {
    lang: Language,
    pdfs: Vec<PathBuf>,
    mode: OutputMode,
    out_dir: Option<PathBuf>,
    overwrite: bool,
    advanced_open: bool,
    settings: Settings,
    models: Vec<ModelFile>,
    models_error: Option<String>,
    fetching: bool,
    rows: Vec<Row>,
    running: bool,
    cancel: Arc<AtomicBool>,
    events_tx: Sender<Event>,
    events_rx: Receiver<Event>,
    message: Option<(Color32, String)>,
    debug: DebugHooks,
    /// 雲端模式的同意畫面是否開著。
    #[cfg(feature = "cloud")]
    consent_dialog: bool,
    /// 轉換前的確認畫面文字；`Some` 時顯示。
    #[cfg(feature = "cloud")]
    confirm: Option<String>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, mut debug: DebugHooks) -> Self {
        let preset = debug.take_preset();
        let lang = preset.lang.unwrap_or_else(Language::detect);
        install_cjk_font(&cc.egui_ctx, lang);
        let (events_tx, events_rx) = channel();
        let mut app = Self {
            lang,
            pdfs: Vec::new(),
            mode: OutputMode::Standard,
            // 一般版預設與 PDF 同資料夾。App Store 版沒有預設：沙盒只開放使用者在面板選的資料夾
            out_dir: None,
            overwrite: false,
            advanced_open: false,
            settings: Settings::default(),
            models: Vec::new(),
            models_error: None,
            fetching: false,
            rows: Vec::new(),
            running: false,
            cancel: Arc::new(AtomicBool::new(false)),
            events_tx,
            events_rx,
            message: None,
            debug,
            #[cfg(feature = "cloud")]
            consent_dialog: false,
            #[cfg(feature = "cloud")]
            confirm: None,
        };
        app.refresh_models();
        // 雲端模式：有同意紀錄才勾選；金鑰從鑰匙圈讀（macOS 順便搬移舊的 cloud.json）
        #[cfg(feature = "cloud")]
        {
            app.settings.consent =
                n2p_cloud::ConsentRecord::default_location().and_then(|record| record.load());
            app.settings.nb3_enabled = app.settings.consent.is_some();
            if let Some(key) = n2p_cloud::load_saved_key() {
                app.settings.gemini_api_key = key;
            }
            // 刪掉超過保留期限的雲端快取；失敗不影響使用
            if let Some(dir) = n2p_cloud::default_cache_dir() {
                std::thread::spawn(move || {
                    let _ =
                        n2p_cloud::Cache::new(dir).purge_older_than(n2p_pipeline::CACHE_MAX_AGE);
                });
            }
        }
        DebugHooks::apply_settings(&preset, &mut app.settings);
        #[cfg(feature = "cloud")]
        {
            if let Some(mode) = preset.nb3 {
                app.settings.nb3_mode = mode;
                if app.settings.consent.is_some() {
                    app.settings.nb3_enabled = true;
                } else {
                    app.consent_dialog = true;
                }
            }
            if preset.key_from_env
                && let Ok(key) = std::env::var("GEMINI_API_KEY")
            {
                app.settings.gemini_api_key = key;
            }
        }
        model::add_pdfs(&mut app.pdfs, preset.pdfs);
        if let Some(mode) = preset.mode {
            app.mode = mode;
        }
        if let Some(dir) = preset.out_dir {
            app.out_dir = Some(dir);
        }
        app.overwrite = preset.overwrite;
        app.advanced_open = preset.advanced_open;
        app
    }

    fn refresh_models(&mut self) {
        match n2p_image::models::manifest() {
            Ok(models) => {
                self.models = models;
                self.models_error = None;
            }
            Err(error) => self.models_error = Some(error),
        }
    }

    fn ready(&self, purpose: Purpose) -> bool {
        !self.models.is_empty() && n2p_image::models::ready(&self.models, purpose)
    }

    /// App Store 版沒有預設輸出資料夾：先請使用者選。選了（或不需要選）回傳 `true`。
    fn ensure_out_dir(&mut self) -> bool {
        let s = self.lang.strings();
        if cfg!(feature = "appstore") && self.out_dir.is_none() {
            self.out_dir = pick_output_dir(s.choose_output_folder_title);
            if self.out_dir.is_none() {
                self.message = Some((ERROR, s.select_output_folder_first.into()));
                return false;
            }
        }
        true
    }

    /// 按下「開始轉換」：有頁面要送 NB3 時先顯示確認畫面。
    fn request_start(&mut self, ctx: &egui::Context) {
        self.message = None;
        if !self.ensure_out_dir() {
            return;
        }
        #[cfg(feature = "cloud")]
        if self.settings.nb3_enabled && self.mode.variants().contains(&model::Variant::Objects) {
            match self.nb3_confirm_text() {
                Ok(Some(text)) => {
                    self.confirm = Some(text);
                    return;
                }
                // 沒有頁面要送出（例如物件版都已存在）：直接開始
                Ok(None) => {}
                Err(error) => {
                    self.message = Some((ERROR, error));
                    return;
                }
            }
        }
        self.start(ctx);
    }

    /// 確認畫面的文字；沒有頁面要送出時回傳 `None`。
    #[cfg(feature = "cloud")]
    fn nb3_confirm_text(&self) -> Result<Option<String>, String> {
        let lang = self.lang;
        let jobs = model::plan_jobs(
            &self.pdfs,
            self.mode,
            self.out_dir.as_deref(),
            self.overwrite,
            lang,
        );
        let range = match self.settings.pages.trim() {
            "" => None,
            text => Some(n2p_pipeline::parse_page_range(text).map_err(|e| e.to_string())?),
        };
        let pages = model::nb3_page_total(&jobs, range.as_deref(), &mut |pdf| {
            n2p_pipeline::page_count(pdf)
                .map_err(|error| lang.page_count_failed(&file_name(pdf), &error.to_string()))
        })?;
        if pages == 0 {
            return Ok(None);
        }
        let estimate = model::estimate_nb3(pages);
        Ok(Some(lang.confirm_send(
            pages,
            estimate.minutes_low,
            estimate.minutes_high,
        )))
    }

    fn start(&mut self, ctx: &egui::Context) {
        self.message = None;
        if !self.ensure_out_dir() {
            return;
        }
        let lama_ready = self.ready(Purpose::Erase);
        let planned = model::plan_jobs(
            &self.pdfs,
            self.mode,
            self.out_dir.as_deref(),
            self.overwrite,
            self.lang,
        );
        let mut queue = Vec::new();
        self.rows.clear();
        for (index, (job, plan)) in planned.into_iter().enumerate() {
            let (status, nb3) = if plan == Plan::Convert {
                match model::convert_options(job.variant, &self.settings, lama_ready, self.lang) {
                    Ok(options) => {
                        let nb3 = uses_nb3(&options);
                        queue.push((index, job.clone(), options));
                        (Status::Waiting, nb3)
                    }
                    Err(error) => {
                        self.message = Some((ERROR, error));
                        self.rows.clear();
                        return;
                    }
                }
            } else {
                (Status::Skipped(plan), false)
            };
            self.rows.push(Row { job, status, nb3 });
        }
        if queue.is_empty() {
            self.message = Some((WARN, self.lang.strings().nothing_to_convert.into()));
            return;
        }
        self.cancel = Arc::new(AtomicBool::new(false));
        self.running = true;
        let ctx = ctx.clone();
        worker::spawn(
            queue,
            self.cancel.clone(),
            self.events_tx.clone(),
            self.lang,
            move || ctx.request_repaint(),
        );
    }

    fn drain_events(&mut self) {
        let lang = self.lang;
        let s = lang.strings();
        while let Ok(event) = self.events_rx.try_recv() {
            match event {
                Event::Started { index } => {
                    let row = &mut self.rows[index];
                    row.status = Status::Running(model::JobProgress::new(row.nb3, lang));
                }
                Event::Progress { index, progress } => {
                    if let Status::Running(job) = &mut self.rows[index].status {
                        job.apply(progress, lang);
                    }
                }
                Event::Finished { index, result } => {
                    self.rows[index].status = match result {
                        Outcome::Done(report) => Status::Done {
                            text_boxes: report.text_boxes,
                            pictures: report.pictures,
                            nb3_report: self.nb3_report(&report),
                        },
                        Outcome::Failed(error) => Status::Failed(error),
                        Outcome::Cancelled => Status::Cancelled,
                    }
                }
                Event::Idle => {
                    self.running = false;
                    let done = self
                        .rows
                        .iter()
                        .filter(|r| matches!(r.status, Status::Done { .. }))
                        .count();
                    let failed = self
                        .rows
                        .iter()
                        .filter(|r| matches!(r.status, Status::Failed(_)))
                        .count();
                    self.message = Some(if failed > 0 {
                        (ERROR, lang.summary_with_failures(done, failed))
                    } else if self.cancel.load(Ordering::Relaxed) {
                        (WARN, lang.summary_cancelled(done))
                    } else {
                        (OK, lang.summary_all_done(done))
                    });
                }
                Event::Fetched(result) => {
                    self.fetching = false;
                    self.refresh_models();
                    self.message = Some(match result {
                        Ok(()) => (OK, s.models_downloaded.into()),
                        Err(error) => (ERROR, lang.model_download_failed(&error)),
                    });
                }
            }
        }
    }

    /// 轉換中設定不能改，所以完成時的細度就是這份工作用的細度。
    fn nb3_report(&self, report: &n2p_pipeline::ConvertReport) -> Vec<String> {
        #[cfg(feature = "cloud")]
        if let Some(summary) = &report.nb3 {
            return model::nb3_report_lines(summary, self.settings.nb3_mode, self.lang);
        }
        let _ = report;
        Vec::new()
    }

    /// 整體進度、目前工作的說明，以及（有 NB3 時）逐頁狀態。
    fn overall_progress(&self) -> Option<(f32, String, Vec<String>)> {
        let active: Vec<&Row> = self
            .rows
            .iter()
            .filter(|r| !matches!(r.status, Status::Skipped(_)))
            .collect();
        if active.is_empty() {
            return None;
        }
        let mut sum = 0.0;
        let mut label = String::new();
        let mut pages = Vec::new();
        for (position, row) in active.iter().enumerate() {
            sum += match &row.status {
                Status::Waiting => 0.0,
                Status::Running(job) => {
                    label = self.lang.overall_progress_label(
                        position + 1,
                        active.len(),
                        &file_name(&row.job.pdf),
                        row.job.variant.label(self.lang),
                        job.stage(),
                    );
                    pages = job
                        .board()
                        .map(|board| board.page_lines(self.lang))
                        .unwrap_or_default();
                    job.fraction()
                }
                _ => 1.0,
            };
        }
        Some((sum / active.len() as f32, label, pages))
    }
}

impl App {
    /// 同意畫面或確認畫面開著。
    fn dialog_open(&self) -> bool {
        #[cfg(feature = "cloud")]
        return self.consent_dialog || self.confirm.is_some();
        #[cfg(not(feature = "cloud"))]
        false
    }

    /// 刪除已儲存的金鑰並清空欄位。
    #[cfg(feature = "cloud")]
    fn delete_key_button(&mut self, ui: &mut egui::Ui) {
        if ui.button(self.lang.cloud().delete_key).clicked() {
            match n2p_cloud::clear_saved_key() {
                Ok(()) => self.settings.gemini_api_key.clear(),
                Err(error) => {
                    self.message = Some((ERROR, self.lang.delete_key_failed(&error.to_string())));
                }
            }
        }
    }
}

impl eframe::App for App {
    /// 轉換中關閉 App：先取消（終止 curl），等工作執行緒清掉暫存再結束。
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.running {
            self.cancel.store(true, Ordering::Relaxed);
            worker::wait_for_idle(&self.events_rx, std::time::Duration::from_secs(3));
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_events();

        // 拖放 PDF
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if !dropped.is_empty() && !model::accepts_dropped_files(self.running, self.dialog_open()) {
            if !self.running {
                self.message = Some((WARN, self.lang.cloud().close_dialog_first.into()));
            }
        } else if !dropped.is_empty() {
            let count = dropped.len();
            let added = model::add_pdfs(&mut self.pdfs, dropped);
            if added < count {
                self.message = Some((WARN, self.lang.strings().only_unadded_pdfs.into()));
            }
        }
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());

        egui::TopBottomPanel::bottom("actions").show(ctx, |ui| {
            ui.add_space(8.0);
            self.actions(ui, ctx);
            ui.add_space(8.0);
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.heading(self.lang.strings().heading);
                ui.add_space(6.0);
                self.first_run(ui);
                self.sources(ui, hovering);
                ui.add_space(10.0);
                self.output_options(ui);
                ui.add_space(10.0);
                self.advanced(ui);
                ui.add_space(10.0);
                self.queue(ui);
            });
        });

        #[cfg(feature = "cloud")]
        if self.consent_dialog {
            self.consent_modal(ctx);
        }
        #[cfg(feature = "cloud")]
        if self.confirm.is_some() {
            self.confirm_modal(ctx);
        }

        self.debug.tick(ctx, self.running);
        if self.debug.autofetch_due() && self.missing_models() {
            self.fetch(ctx);
        }
        if !self.fetching && self.debug.autostart_due() {
            self.start(ctx);
        }
        if self.debug.cancel_due(self.running) {
            self.cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl App {
    fn missing_models(&self) -> bool {
        self.models.iter().any(|m| m.state() != ModelState::Ready)
    }

    fn fetch(&mut self, ctx: &egui::Context) {
        self.fetching = true;
        self.message = None;
        let ctx = ctx.clone();
        worker::fetch_models(self.events_tx.clone(), self.lang, move || {
            ctx.request_repaint()
        });
    }

    /// 缺模型時放在最上方：第一次使用的人一定看得到。
    fn first_run(&mut self, ui: &mut egui::Ui) {
        if !self.fetching && !self.missing_models() {
            return;
        }
        let lang = self.lang;
        let s = lang.strings();
        let (done, total) = n2p_image::models::download_progress(&self.models);
        let mb = |bytes: u64| bytes as f64 / 1_000_000.0;
        section(ui, s.first_run_title, |ui| {
            if self.fetching {
                ui.add(
                    egui::ProgressBar::new(done as f32 / total.max(1) as f32)
                        .text(lang.downloading_progress(mb(done), mb(total))),
                );
                // curl 在背景寫檔，定時重畫以更新進度
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(500));
            } else {
                ui.label(lang.first_run_prompt(mb(total - done)));
                if ui
                    .add_enabled(!self.running, egui::Button::new(s.download_models))
                    .clicked()
                {
                    self.fetch(ui.ctx());
                }
                note(ui, s.first_run_note);
            }
        });
        ui.add_space(10.0);
    }

    fn sources(&mut self, ui: &mut egui::Ui, hovering: bool) {
        let s = self.lang.strings();
        section(ui, s.sources_title, |ui| {
            if self.pdfs.is_empty() {
                let text = if hovering {
                    s.drop_to_add
                } else {
                    s.drag_or_add_pdf
                };
                ui.label(RichText::new(text).weak());
            }
            let mut remove = None;
            for (index, pdf) in self.pdfs.iter().enumerate() {
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!self.running, egui::Button::new(s.remove).small())
                        .clicked()
                    {
                        remove = Some(index);
                    }
                    ui.label(file_name(pdf))
                        .on_hover_text(pdf.display().to_string());
                });
            }
            if let Some(index) = remove {
                self.pdfs.remove(index);
            }
            ui.horizontal(|ui| {
                ui.add_enabled_ui(!self.running, |ui| {
                    if ui.button(s.add_pdf).clicked() {
                        if let Some(files) = rfd::FileDialog::new()
                            .add_filter("PDF", &["pdf", "PDF"])
                            .pick_files()
                        {
                            model::add_pdfs(&mut self.pdfs, files);
                        }
                    }
                    if !self.pdfs.is_empty() && ui.button(s.clear_all).clicked() {
                        self.pdfs.clear();
                        self.rows.clear();
                    }
                });
            });
        });
    }

    fn output_options(&mut self, ui: &mut egui::Ui) {
        let s = self.lang.strings();
        let sam_ready = self.ready(Purpose::Objects);
        section(ui, s.output_version_title, |ui| {
            ui.add_enabled_ui(!self.running, |ui| {
                ui.radio_value(&mut self.mode, OutputMode::Standard, s.standard_recommended);
                note(ui, s.standard_note);
                ui.radio_value(&mut self.mode, OutputMode::Objects, s.objects_experimental);
                note(ui, s.objects_note);
                ui.radio_value(&mut self.mode, OutputMode::Both, s.generate_both);
            });
            if self.mode.needs_sam() && !sam_ready {
                ui.label(RichText::new(s.missing_sam_warning).color(WARN));
            }
        });

        section(ui, s.output_location_title, |ui| {
            ui.add_enabled_ui(!self.running, |ui| {
                if cfg!(feature = "appstore") {
                    self.sandboxed_output_dir(ui);
                } else {
                    self.output_dir(ui);
                }
                ui.checkbox(&mut self.overwrite, s.overwrite_existing);
                note(ui, s.powerpoint_open_note);
            });
        });
    }

    /// App Store 版：沙盒只能寫入使用者在面板裡選的資料夾。
    fn sandboxed_output_dir(&mut self, ui: &mut egui::Ui) {
        let s = self.lang.strings();
        ui.horizontal(|ui| {
            ui.label(s.save_to);
            let (shown, full, button) = match &self.out_dir {
                Some(dir) => (
                    display_name(dir),
                    dir.display().to_string(),
                    s.change_folder,
                ),
                None => (
                    s.not_selected_ask_on_convert.to_owned(),
                    String::new(),
                    s.choose_folder,
                ),
            };
            let label = ui.add(egui::Label::new(shown).truncate());
            if !full.is_empty() {
                label.on_hover_text(full);
            }
            if ui.button(button).clicked() {
                if let Some(dir) = pick_output_dir(s.choose_output_folder_title) {
                    self.out_dir = Some(dir);
                }
            }
        });
    }

    /// 一般版：預設與 PDF 同資料夾，也可指定資料夾。
    fn output_dir(&mut self, ui: &mut egui::Ui) {
        let s = self.lang.strings();
        ui.horizontal(|ui| {
            let mut custom = self.out_dir.is_some();
            ui.radio_value(&mut custom, false, s.same_folder_as_pdf);
            ui.radio_value(&mut custom, true, s.custom_folder);
            if custom && self.out_dir.is_none() {
                self.out_dir = rfd::FileDialog::new().pick_folder();
            } else if !custom {
                self.out_dir = None;
            }
        });
        if let Some(shown) = self.out_dir.as_ref().map(|d| d.display().to_string()) {
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(RichText::new(shown).monospace()).truncate());
                if ui.button(s.change_folder).clicked() {
                    if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                        self.out_dir = Some(dir);
                    }
                }
            });
        }
    }

    /// 進階設定裡的雲端模式區塊。
    #[cfg(feature = "cloud")]
    fn cloud_section(&mut self, ui: &mut egui::Ui) {
        use n2p_cloud::LayersMode;
        let lang = self.lang;
        let c = lang.cloud();
        ui.add_space(6.0);
        ui.label(RichText::new(c.section_title).strong());
        let mut checked = self.settings.nb3_enabled;
        if ui.checkbox(&mut checked, c.enable_checkbox).changed() {
            if !checked {
                // 取消勾選即撤回同意；下次勾選重新詢問
                self.settings.nb3_enabled = false;
                self.settings.consent = None;
                if let Some(record) = n2p_cloud::ConsentRecord::default_location()
                    && let Err(error) = record.revoke()
                {
                    self.message = Some((ERROR, lang.consent_delete_failed(&error.to_string())));
                }
            } else if self.settings.consent.is_some() {
                self.settings.nb3_enabled = true;
            } else {
                // 維持未勾選，先讓使用者讀資料傳送說明
                self.consent_dialog = true;
            }
        }
        ui.indent("nb3-options", |ui| {
            if self.settings.nb3_enabled {
                ui.horizontal(|ui| {
                    ui.label("API Key");
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut self.settings.gemini_api_key)
                            .password(true)
                            .hint_text(c.key_hint)
                            .desired_width(240.0),
                    );
                    if response.lost_focus()
                        && model::key_looks_valid(&self.settings.gemini_api_key)
                        && let Err(error) = n2p_cloud::save_key(&self.settings.gemini_api_key)
                    {
                        self.message = Some((ERROR, lang.save_key_failed(&error.to_string())));
                    }
                    self.delete_key_button(ui);
                });
                ui.horizontal(|ui| {
                    ui.label(c.detail_label);
                    ui.radio_value(
                        &mut self.settings.nb3_mode,
                        LayersMode::Standard,
                        c.detail_standard,
                    );
                    ui.radio_value(&mut self.settings.nb3_mode, LayersMode::Fine, c.detail_fine);
                });
                if self.mode == OutputMode::Standard {
                    ui.label(RichText::new(c.objects_only_note).color(WARN));
                }
            }
            // 撤回同意後（或舊版搬來的金鑰）仍可刪除金鑰，不必重新同意
            if !self.settings.nb3_enabled && self.settings.offers_key_deletion() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(c.key_saved).weak());
                    self.delete_key_button(ui);
                });
            }
            ui.label(RichText::new(c.billing_note).weak().size(12.0));
            // 轉換中整個區塊停用：清除會刪掉進行中的暫存
            if ui.button(c.clear_cache).clicked() {
                let purged = n2p_cloud::default_cache_dir()
                    .ok_or_else(|| c.cache_folder_missing.to_owned())
                    .and_then(|dir| {
                        n2p_cloud::Cache::new(dir)
                            .purge_older_than(std::time::Duration::ZERO)
                            .map_err(|e| e.to_string())
                    });
                self.message = Some(match purged {
                    Ok(count) => (OK, lang.cache_cleared(count)),
                    Err(error) => (ERROR, lang.cache_clear_failed(&error)),
                });
            }
        });
    }

    /// 轉換前的確認：再按一次「開始轉換」才送出。
    #[cfg(feature = "cloud")]
    fn confirm_modal(&mut self, ctx: &egui::Context) {
        let Some(text) = self.confirm.clone() else {
            return;
        };
        let c = self.lang.cloud();
        let modal = egui::Modal::new(egui::Id::new("nb3-confirm")).show(ctx, |ui| {
            ui.set_max_width(480.0);
            ui.label(RichText::new(text).strong());
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let start = ui.button(RichText::new(c.confirm_start).strong()).clicked();
                let back = ui.button(c.back).clicked();
                (start, back)
            })
            .inner
        });
        let (start, back) = modal.inner;
        if start {
            self.confirm = None;
            self.start(ctx);
        } else if back || modal.should_close() {
            self.confirm = None;
        }
    }

    /// 雲端模式的同意畫面：按「同意並啟用」才寫入同意紀錄並勾選。
    #[cfg(feature = "cloud")]
    fn consent_modal(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        let c = lang.cloud();
        let modal = egui::Modal::new(egui::Id::new("nb3-consent")).show(ctx, |ui| {
            ui.set_max_width(520.0);
            ui.heading(c.consent_title);
            ui.add_space(6.0);
            ui.label(c.consent_intro);
            ui.add_space(4.0);
            for line in c.consent_lines {
                ui.label(format!("• {line}"));
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let agree = ui.button(RichText::new(c.consent_agree).strong()).clicked();
                let cancel = ui.button(lang.strings().cancel).clicked();
                (agree, cancel)
            })
            .inner
        });
        let (agree, cancel) = modal.inner;
        if agree {
            let granted = n2p_cloud::ConsentRecord::default_location()
                .ok_or_else(|| c.settings_folder_missing.to_owned())
                .and_then(|record| record.grant().map_err(|e| e.to_string()));
            match granted {
                Ok(consent) => {
                    self.settings.consent = Some(consent);
                    self.settings.nb3_enabled = true;
                }
                Err(error) => {
                    self.message = Some((ERROR, lang.consent_save_failed(&error.to_string())))
                }
            }
            self.consent_dialog = false;
        } else if cancel || modal.should_close() {
            self.consent_dialog = false;
        }
    }

    fn advanced(&mut self, ui: &mut egui::Ui) {
        let s = self.lang.strings();
        // 固定 id_salt：切換語言時標題文字改變，不重設展開／收合狀態
        egui::CollapsingHeader::new(s.advanced_settings)
            .id_salt("advanced_settings")
            .default_open(self.advanced_open)
            .show(ui, |ui| {
                ui.add_enabled_ui(!self.running, |ui| {
                    let prev_lang = self.lang;
                    ui.horizontal(|ui| {
                        ui.label(s.ui_language);
                        egui::ComboBox::from_id_salt("ui_language")
                            .selected_text(self.lang.display_name())
                            .show_ui(ui, |ui| {
                                for &candidate in Language::ALL {
                                    ui.selectable_value(
                                        &mut self.lang,
                                        candidate,
                                        candidate.display_name(),
                                    );
                                }
                            });
                    });
                    if self.lang != prev_lang {
                        install_cjk_font(ui.ctx(), self.lang);
                    }
                    let s = self.lang.strings();
                    ui.checkbox(
                        &mut self.settings.high_res_background,
                        s.high_res_background,
                    );
                    ui.checkbox(&mut self.settings.widescreen, s.pad_to_16x9);
                    ui.horizontal(|ui| {
                        ui.label(s.page_range);
                        ui.add(
                            egui::TextEdit::singleline(&mut self.settings.pages)
                                .hint_text(s.page_range_hint)
                                .desired_width(160.0),
                        );
                    });
                });
                let lang = self.lang;
                let s = lang.strings();
                #[cfg(feature = "cloud")]
                ui.add_enabled_ui(!self.running, |ui| self.cloud_section(ui));
                ui.add_space(6.0);
                ui.label(RichText::new(s.models_heading).strong());
                if let Some(error) = &self.models_error {
                    ui.label(RichText::new(error).color(ERROR));
                }
                for model in &self.models {
                    let (color, text) = match model.state() {
                        ModelState::Ready => (OK, s.model_ready.to_owned()),
                        ModelState::Missing => (WARN, s.model_missing.to_owned()),
                        ModelState::Partial { size } => {
                            (WARN, lang.model_partial(size, model.expected_size))
                        }
                    };
                    ui.horizontal(|ui| {
                        ui.label(lang.model_name(model));
                        ui.label(RichText::new(text).color(color));
                    });
                    // 只在模型已下載時才有意義：沒下載就談不上 GPU 版
                    if model.state() == ModelState::Ready {
                        match model.gpu_converted() {
                            Some(true) => note(ui, s.gpu_ready_note),
                            Some(false) => note(ui, s.gpu_pending_note),
                            None => {}
                        }
                    }
                }
                let all_ready = self.ready(Purpose::Erase) && self.ready(Purpose::Objects);
                if !all_ready {
                    ui.horizontal(|ui| {
                        let button = ui.add_enabled(
                            !self.fetching && !self.running,
                            egui::Button::new(s.download_missing_models),
                        );
                        if self.fetching {
                            ui.spinner();
                            ui.label(s.downloading);
                        }
                        if button.clicked() {
                            self.fetch(ui.ctx());
                        }
                    });
                }
                note(ui, s.models_fallback_note);
            });
    }

    fn queue(&mut self, ui: &mut egui::Ui) {
        if self.rows.is_empty() {
            return;
        }
        let lang = self.lang;
        let s = lang.strings();
        section(ui, s.results_title, |ui| {
            for (index, row) in self.rows.iter().enumerate() {
                ui.horizontal(|ui| {
                    let name = lang
                        .job_display_name(&file_name(&row.job.pdf), row.job.variant.label(lang));
                    match &row.status {
                        Status::Waiting => {
                            ui.label(RichText::new(s.status_waiting).weak());
                            ui.label(name);
                        }
                        Status::Running(job) => {
                            ui.spinner();
                            ui.label(name);
                            ui.label(
                                RichText::new(
                                    lang.running_stage_percent(job.stage(), job.fraction() * 100.0),
                                )
                                .weak(),
                            );
                        }
                        Status::Done {
                            text_boxes,
                            pictures,
                            ..
                        } => {
                            ui.label(RichText::new(s.status_done).color(OK));
                            ui.label(name);
                            let pics =
                                (row.job.variant == model::Variant::Objects).then_some(*pictures);
                            let detail = lang.done_detail(*text_boxes, pics);
                            ui.label(RichText::new(detail).weak());
                            if ui.small_button(s.open_file).clicked() {
                                open_file(&row.job.out);
                            }
                            let reveal_label = if cfg!(target_os = "windows") {
                                s.reveal_in_explorer
                            } else {
                                s.reveal_in_finder
                            };
                            if ui.small_button(reveal_label).clicked() {
                                reveal_in_finder(&row.job.out);
                            }
                        }
                        Status::Skipped(plan) => {
                            ui.label(RichText::new(s.status_skipped).color(WARN));
                            ui.label(name);
                            ui.label(RichText::new(plan.describe(lang)).weak());
                        }
                        Status::Failed(error) => {
                            ui.label(RichText::new(s.status_failed).color(ERROR));
                            ui.label(name);
                            ui.label(RichText::new(error).color(ERROR));
                        }
                        Status::Cancelled => {
                            ui.label(RichText::new(s.status_cancelled).color(WARN));
                            ui.label(name);
                        }
                    }
                });
                if let Status::Done { nb3_report, .. } = &row.status
                    && !nb3_report.is_empty()
                {
                    ui.indent(("nb3-report", index), |ui| {
                        egui::CollapsingHeader::new(self.lang.cloud().report_heading)
                            .id_salt(("nb3-report", index))
                            .show(ui, |ui| {
                                for line in nb3_report {
                                    ui.label(RichText::new(line).size(12.0));
                                }
                            });
                    });
                }
            }
        });
    }

    fn actions(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let s = self.lang.strings();
        if self.running {
            if let Some((fraction, label, pages)) = self.overall_progress() {
                let bar = ui.add(egui::ProgressBar::new(fraction).show_percentage());
                if !pages.is_empty() {
                    bar.on_hover_ui(|ui| {
                        for line in &pages {
                            ui.label(line);
                        }
                    });
                }
                ui.label(label);
            }
            if self.rows.iter().any(|row| row.nb3) {
                ui.label(RichText::new(self.lang.cloud().keep_awake_note).color(WARN));
            }
        } else if let Some((color, text)) = &self.message {
            ui.label(RichText::new(text).color(*color));
        }
        ui.horizontal(|ui| {
            if self.running {
                let cancelling = self.cancel.load(Ordering::Relaxed);
                let text = if cancelling { s.cancelling } else { s.cancel };
                if ui
                    .add_enabled(!cancelling, egui::Button::new(text))
                    .clicked()
                {
                    self.cancel.store(true, Ordering::Relaxed);
                }
            } else {
                let count = self.pdfs.len() * self.mode.variants().len();
                let label = self.lang.start_conversion(count);
                // 雲端模式只套用在物件版：只有要產生物件版時才擋
                let blocker = self
                    .mode
                    .variants()
                    .contains(&model::Variant::Objects)
                    .then(|| self.settings.cloud_blocker(self.lang))
                    .flatten();
                if ui
                    .add_enabled(
                        count > 0 && !self.fetching && blocker.is_none(),
                        egui::Button::new(RichText::new(label).strong()),
                    )
                    .clicked()
                {
                    self.request_start(ctx);
                }
                if let Some(reason) = blocker {
                    ui.label(RichText::new(reason).color(WARN));
                }
            }
            ui.label(RichText::new(s.speed_estimate_note).weak());
        });
    }
}

/// 這份工作會不會送頁面到 NB3。
#[cfg(feature = "cloud")]
fn uses_nb3(options: &n2p_pipeline::ConvertOptions) -> bool {
    options.cloud_layers.is_some()
}

#[cfg(not(feature = "cloud"))]
fn uses_nb3(_: &n2p_pipeline::ConvertOptions) -> bool {
    false
}

fn section(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::group(ui.style())
        .inner_margin(10.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).strong().size(15.0));
            ui.add_space(4.0);
            body(ui);
        });
}

fn note(ui: &mut egui::Ui, text: &str) {
    ui.indent(text, |ui| {
        ui.label(RichText::new(text).weak().size(12.0));
    });
}

fn file_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// 用 macOS 的 `open` 開檔或在 Finder 顯示。
// 走 NSWorkspace 而不是啟動 `open` 子程序：App Sandbox 下子程序繼承沙盒，行為不可靠。
fn pick_output_dir(title: &str) -> Option<PathBuf> {
    rfd::FileDialog::new().set_title(title).pick_folder()
}

/// 檔案總管／Finder 顯示的資料夾名稱（例如「下載項目」），不露出含使用者名稱的完整路徑。
#[cfg(target_os = "macos")]
fn display_name(path: &std::path::Path) -> String {
    let path = NSString::from_str(&path.to_string_lossy());
    NSFileManager::defaultManager()
        .displayNameAtPath(&path)
        .to_string()
}

#[cfg(not(target_os = "macos"))]
fn display_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(target_os = "macos")]
fn open_file(path: &std::path::Path) {
    if let Some(url) = NSURL::from_file_path(path) {
        NSWorkspace::sharedWorkspace().openURL(&url);
    }
}

#[cfg(target_os = "windows")]
fn open_file(path: &std::path::Path) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = std::process::Command::new("rundll32.exe")
        .arg("url.dll,FileProtocolHandler")
        .arg(path)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn open_file(path: &std::path::Path) {
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}

#[cfg(target_os = "macos")]
fn reveal_in_finder(path: &std::path::Path) {
    if let Some(url) = NSURL::from_file_path(path) {
        NSWorkspace::sharedWorkspace()
            .activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
    }
}

#[cfg(target_os = "windows")]
fn reveal_in_finder(path: &std::path::Path) {
    let mut arg = std::ffi::OsString::from("/select,");
    arg.push(path.as_os_str());
    let _ = std::process::Command::new("explorer.exe").arg(arg).spawn();
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn reveal_in_finder(path: &std::path::Path) {
    if let Some(parent) = path.parent() {
        let _ = std::process::Command::new("xdg-open").arg(parent).spawn();
    }
}

/// 系統內建的日文與中文字型候選 (平台別)。
fn cjk_font_candidates() -> (Vec<PathBuf>, Vec<PathBuf>) {
    if cfg!(target_os = "macos") {
        (
            vec![
                PathBuf::from("/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc"),
                PathBuf::from("/System/Library/Fonts/Supplemental/Arial Unicode.ttf"),
            ],
            vec![
                PathBuf::from("/System/Library/Fonts/Hiragino Sans GB.ttc"),
                PathBuf::from("/System/Library/Fonts/STHeiti Medium.ttc"),
                PathBuf::from("/System/Library/Fonts/Supplemental/Arial Unicode.ttf"),
            ],
        )
    } else if cfg!(target_os = "windows") {
        let sys_fonts = std::env::var_os("SystemRoot")
            .filter(|v| !v.is_empty())
            .map(|r| PathBuf::from(r).join("Fonts"))
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows\Fonts"));
        let mut zh = Vec::new();
        if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            let user_fonts = PathBuf::from(local)
                .join("Microsoft")
                .join("Windows")
                .join("Fonts");
            zh.push(user_fonts.join("NotoSansTC-Regular.ttf"));
            zh.push(user_fonts.join("NotoSansTC-VariableFont_wght.ttf"));
        }
        zh.push(sys_fonts.join("NotoSansTC-Regular.ttf"));
        zh.push(sys_fonts.join("msjh.ttc"));
        zh.push(sys_fonts.join("msyh.ttc"));
        zh.push(sys_fonts.join("yugothm.ttc"));
        zh.push(sys_fonts.join("arialuni.ttf"));
        let ja = vec![
            sys_fonts.join("YuGothM.ttc"),
            sys_fonts.join("meiryo.ttc"),
            sys_fonts.join("msgothic.ttc"),
        ];
        (ja, zh)
    } else {
        let noto = vec![
            PathBuf::from("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc"),
            PathBuf::from("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc"),
        ];
        (noto.clone(), noto)
    }
}

/// egui 內建字型沒有中日韓字形。依介面語言優先順序載入系統內建字型，並保留備援字型以涵蓋全部六語字元。
fn install_cjk_font(ctx: &egui::Context, lang: Language) {
    let (ja, zh) = cjk_font_candidates();
    let groups: [Vec<PathBuf>; 2] = if lang == Language::Ja {
        [ja, zh]
    } else {
        [zh, ja]
    };

    let mut fonts = egui::FontDefinitions::default();
    let mut loaded = Vec::new();
    for (idx, candidates) in groups.iter().enumerate() {
        if let Some(data) = candidates.iter().find_map(|p| std::fs::read(p).ok()) {
            let key = format!("cjk_{idx}");
            fonts
                .font_data
                .insert(key.clone(), Arc::new(egui::FontData::from_owned(data)));
            loaded.push(key);
        }
    }
    if loaded.is_empty() {
        return;
    }
    // 放在第一順位：中日韓與拉丁字元都優先走系統字型，基線才會對齊；
    // 同時掛上第二順位字型，讓語言選單同時顯示「繁體中文／简体中文／日本語」也不缺字。
    let proportional = fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default();
    for (pos, key) in loaded.iter().enumerate() {
        proportional.insert(pos, key.clone());
    }
    let monospace = fonts
        .families
        .entry(egui::FontFamily::Monospace)
        .or_default();
    for key in loaded {
        monospace.push(key);
    }
    ctx.set_fonts(fonts);
}

#[cfg(all(test, feature = "cloud"))]
mod tests {
    use crate::i18n::Language;

    /// 同意畫面（繁中）與隱私權政策（中英文）對快取保留的說法一致：過期項目在下次開啟 App 時刪除。
    #[test]
    fn consent_and_privacy_policy_agree_on_cache_retention() {
        let phrase = "超過 7 天的項目會在下次開啟 App 時自動刪除";
        let privacy = include_str!("../../../../PRIVACY.md");
        let zh = Language::ZhTw.cloud().consent_lines;
        assert!(zh.iter().any(|l| l.contains(phrase)));
        assert!(privacy.contains(phrase));
        assert!(privacy.contains("deleted automatically the next time you open the app"));
        // 舊說法（App 不開就不會刪，「最多」不成立）
        assert!(!zh.iter().any(|l| l.contains("最多 7 天")));
        assert!(!privacy.contains("最多 7 天") && !privacy.contains("at most 7 days"));
        // 全語言都要寫出 7 天
        for &lang in Language::ALL {
            assert!(
                lang.cloud().consent_lines.iter().any(|l| l.contains('7')),
                "{lang:?}"
            );
        }
    }
}
