//! 版面模型 + 頁面影像 → PPTX。
//!
//! 移植自 `ppt_creater.py`（`create_ppt_from_paddle_json` 的主流程）與
//! `ppt_refiner.py` 的背景處理段落。
//!
//! ## 每一頁的組成
//!
//! ```text
//! 1. 建立一頁（從內嵌的空白範本複製，共用同一套 master/layout/theme）
//! 2. 文字區塊 → 文字框（依 bbox 高度推算字級、依 label 決定對齊與留白）
//! 3. 圖片/表格/圖表區塊 → 從頁面影像裁切 → 置底的圖片形狀
//! 4. 擦除已轉成文字框或圖片的區域 → 剩下的影像當投影片背景
//! ```
//!
//! 第 2 步先做、第 3 步置底，因此視覺層序是：背景 < 圖片 < 文字。
//!
//! ## 與 Python 版的刻意差異
//!
//! * **不需要 `clean_ppt`**：自己產生 XML，不會有 Spire 的評估水印。
//! * **背景解析度可選**：Python 版把頁面 PNG 縮到「點數尺寸」（例如 2867×1600
//!   縮成 1376×768）再當背景，等於丟掉一半解析度。這裡預設維持原行為以求等價，
//!   但可以用 [`BackgroundResolution::FullImage`] 保留完整解析度。

pub mod diagnostics;
mod elements;
pub mod fonts;
pub mod fontsize;
mod placement;
mod protection;
mod typography;

pub use protection::{PreservationReason, PreservedText};

use diagnostics::{DiagnosticSink, EraseDiagnostic, PageDiagnostics, TextDiagnostic, bbox_array};
mod nb3;

use n2p_core::{BBox, RgbImage};
use n2p_image::{ContainerBg, ContainerKind, Mask, edge_diversity};
use n2p_layout::{Block, BlockKind, LayoutPage, TextDirection};
use n2p_ooxml::merge;
use n2p_ooxml::{Align, Anchor, AutoFit, Deck, Package, Rect, SlideSize, TextBox};

/// 內嵌的空白簡報範本。
///
/// 由 Spire.Presentation 產生後移除所有形狀與評估水印，只留下 master/layout/theme。
/// 27 KB，含 11 個版面配置。
pub const BLANK_TEMPLATE: &[u8] = include_bytes!("../assets/blank.pptx");

/// 文字框的垂直位移（`delta_y = 2`）。
const TEXT_DELTA_Y_PT: f64 = 2.0;
/// 一般文字的垂直留白。
const V_PADDING_PT: f64 = 5.0;
/// 一般文字的水平留白（Python 版是 `h_padding + h_padding`，各 15）。
const H_PADDING_BODY_PT: f64 = 15.0;
/// 標題的水平留白。
const H_PADDING_TITLE_PT: f64 = 5.0;
/// 最小字級。
const MIN_FONT_SIZE_PT: f64 = 8.0;
/// PowerPoint 單行行距約為 1.2 em。
const LINE_PITCH_RATIO: f64 = 1.2;
/// 文字框排版用的行距倍率（略大於 1.2，含 CJK 字型的額外行高）。
const LINE_SPACING_RATIO: f64 = 1.3;
/// 額外留白（以行數計），吸收字型升降部的差異。
const TEXT_SLACK_LINES: f64 = 0.25;
/// 非中文簡報的預設拉丁字型。
const DEFAULT_LATIN_FONT: &str = "Calibri";
/// 字級上限，避免異常邊界框產生荒謬結果。
const MAX_FONT_SIZE_PT: f64 = 400.0;
/// 使用者沒有指定字型時，代表「自動挑選」。
pub const AUTO_FONT: &str = "auto";

/// 內文是否以中文（全形字）為主。
fn deck_is_cjk_dominant(inputs: &[PageInput<'_>]) -> bool {
    let mut full = 0usize;
    let mut total = 0usize;
    for input in inputs {
        for block in input.layout.text_blocks() {
            for c in block.text.chars().filter(|c| !c.is_whitespace()) {
                total += 1;
                if fontsize::is_full_width(c) {
                    full += 1;
                }
            }
        }
    }
    total > 0 && (full as f64 / total as f64) >= 0.5
}

/// 依簡報內文判斷東亞語系（出現平假名／片假名時選日文字型）。
fn deck_cjk_script(inputs: &[PageInput<'_>]) -> fonts::CjkScript {
    for input in inputs {
        for block in input.layout.text_blocks() {
            if fonts::contains_japanese_kana(&block.text) {
                return fonts::CjkScript::Japanese;
            }
        }
    }
    fonts::CjkScript::TraditionalChinese
}
/// 背景擦除時用的顏色容差（`tolerance=20`）。
const ERASE_TOLERANCE: u8 = 20;
/// 前景圖片向外擴張的像素數（`expand_px=2`）。
const FOREGROUND_EXPAND_PX: i64 = 2;

/// 錯誤型別。
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("PPTX operation failed: {0}")]
    Ooxml(#[from] n2p_ooxml::Error),

    #[error("Image operation failed: {0}")]
    Image(String),

    #[error("No pages available")]
    NoPages,

    #[error("Invalid page dimensions: {0}")]
    BadPageSize(String),

    #[error("Cancelled")]
    Cancelled,

    #[error("Failed to write diagnostics: {0}")]
    Diagnostics(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// 文字與背景的合成方式。
///
/// * [`TextMode::Erase`]：先從背景圖擦掉原稿文字，再把文字框疊上去。
///   需要「像素級正確」的擦除 —— 位置、子彈點、漸層、外框光暈都要對，
///   任何一點沒對上就是可見瑕疵。
/// * [`TextMode::Cover`]：**背景圖完全不動**，每個文字框自帶不透明底色矩形，
///   直接把原稿的文字（連同外框光暈）蓋掉。圖示、裝飾因此不可能被破壞。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextMode {
    /// 覆蓋式：背景不動，文字框自帶底色把原稿文字蓋掉。
    ///
    /// 實測**不比擦除式好**：覆蓋矩形必須比原稿文字大才蓋得住，於是又會壓到
    /// 旁邊的圖示；底色是單一顏色，遇到漸層就看得出來。保留為可選項。
    Cover,
    /// 擦除式（預設）：先擦背景再疊文字。
    #[default]
    Erase,
    /// 疊加式：**背景完全不動**，文字設為全透明。
    ///
    /// 視覺上等於原稿（逐像素相同），文字框仍可選取、可編輯 —— 改動它
    /// （或改顏色）就會顯示出來。這是「文字帶大片光暈、壓在照片上」這類
    /// 無法可靠擦除的頁面的正解（例如 CH7 的深色攝影背景簡報）。
    Overlay,
}

/// 背景擦除的方式。
///
/// Python 版是「把區塊填成邊緣主色」（[`EraseMode::Flat`]）：背景是純色時看不出來，
/// 但遇到漸層或跨越兩種顏色（例如文字壓在藍色圓角框上）就會留下明顯方塊。
///
/// [`EraseMode::Inpaint`] 改用 `n2p-image` 的修補引擎，從四周既有像素插值，
/// 對插圖型簡報明顯較好。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EraseMode {
    /// 填單一顏色。與 Python 版等價。
    Flat,
    /// 從四周插值。
    Inpaint,
    /// 只修補文字筆畫（預設）。子彈點、光暈、圖示因為不是文字色，
    /// 完全不會被動到 —— 不需要任何幾何啟發式。
    #[default]
    StrokeMask,
    /// 用 LaMa 模型重建筆畫（與筆畫周圍的光暈）底下的紋理。
    /// 木紋、照片、漸層光束都能補得合理；代價是要載入 199 MiB 的模型。
    Lama,
}

/// 背景圖的解析度策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackgroundResolution {
    /// 縮到頁面點數尺寸。與 Python 版等價，但會丟失解析度。
    #[default]
    PageSize,
    /// 保留原始點陣化解析度（檔案較大，但背景更清晰）。
    FullImage,
}

/// 產生選項。
#[derive(Debug, Clone)]
pub struct BuildOptions {
    pub font_name: String,
    /// 東亞字型。`None` 時依內文是否以中文為主自動選擇。
    pub east_asian_font_name: Option<String>,
    /// 是否把頁面調整成 16:9。
    pub widescreen: bool,
    /// 是否在背景圖上擦除已轉成文字/圖片的區域。
    pub erase_background_regions: bool,
    /// 擦除方式（僅 `TextMode::Erase` 時有效）。
    pub erase_mode: EraseMode,
    /// 文字與背景的合成方式。
    pub text_mode: TextMode,
    pub background_resolution: BackgroundResolution,
    /// 文字框是否寫入 `<a:normAutofit/>`。
    ///
    /// Python 版（經 Spire）不會寫，因此溢出時文字會超出框外；開啟可修好這件事。
    pub text_autofit: bool,
    /// 把平坦底色背景上的獨立物件切成可移動的圖片（僅 `TextMode::Erase` 有效）。
    pub extract_objects: bool,
    /// 在 `extract_objects` 開啟時，把扁平圖示與色塊物件向量化為 `<asvg:svgBlip>`。
    pub vectorize_objects: bool,
    /// 自動偵測並重建乾淨的原生 UI 卡片（`<p:grpSp>`，物件模式）與原生表格（`<a:tbl>`）。
    pub extract_containers: bool,
    /// `BackgroundResolution::FullImage` 下，若無損 PNG > 700KB 且 92% JPEG 小於 PNG 一半，
    /// 改以 JPEG 內嵌背景圖，顯著縮小攝影類簡報體積。
    pub smart_jpeg_background: bool,
}

impl Default for BuildOptions {
    fn default() -> Self {
        Self {
            font_name: AUTO_FONT.to_owned(),
            east_asian_font_name: None,
            widescreen: false,
            erase_background_regions: true,
            erase_mode: EraseMode::default(),
            text_mode: TextMode::default(),
            background_resolution: BackgroundResolution::PageSize,
            text_autofit: false,
            extract_objects: false,
            vectorize_objects: true,
            extract_containers: true,
            smart_jpeg_background: true,
        }
    }
}

/// 一頁 NB3 場景的來源。組到這一頁時才呼叫 `load`，組完即釋放場景。
pub trait SceneSource: Sync {
    fn load(&self) -> std::result::Result<n2p_svgscene::Scene, String>;
}

/// 回傳複本（給測試與小型呼叫端）。
impl SceneSource for n2p_svgscene::Scene {
    fn load(&self) -> std::result::Result<n2p_svgscene::Scene, String> {
        Ok(self.clone())
    }
}

/// 一頁的輸入。
pub struct PageInput<'a> {
    pub layout: &'a LayoutPage,
    /// 已去水印（或未去水印）的頁面影像，像素座標。
    pub image: &'a RgbImage,
    /// NB3 圖層場景。有值時改用場景組頁，品質檢查不過或載入失敗再退回本機流程。
    pub scene: Option<&'a dyn SceneSource>,
}

/// 這一頁用哪條流程產生。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PageSource {
    /// 本機流程（Vision＋LaMa＋SAM）。
    #[default]
    Local,
    /// NB3 圖層場景。
    Nb3,
    /// 有 NB3 場景但退回本機流程；內容是原因。
    Nb3Fallback(String),
}

/// 單頁建置的統計，方便診斷「為什麼某頁沒有文字」。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageReport {
    pub text_boxes: usize,
    pub skipped_text: usize,
    pub pictures: usize,
    pub preserved_text: Vec<PreservedText>,
    pub source: PageSource,
}

/// 整體建置結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildReport {
    pub pages: Vec<PageReport>,
    pub slide_size: SlideSize,
}

impl Default for BuildReport {
    fn default() -> Self {
        Self {
            pages: Vec::new(),
            slide_size: SlideSize::Screen4x3,
        }
    }
}

/// 自訂整頁複雜區域修補回呼（例如選配 Gemini 遮罩合成式生成修補）。
pub type CustomInpaintHook<'a, 'b> = &'a mut (dyn FnMut(&mut RgbImage, &Mask) -> Result<()> + 'b);

/// 依版面與影像產生整份簡報。
pub fn build_deck(inputs: &[PageInput<'_>], options: &BuildOptions) -> Result<(Deck, BuildReport)> {
    build_deck_with_progress(inputs, options, &mut |_| true)
}

/// 同 [`build_deck`]，每開始一頁前回報頁序（0 起算）。回呼回傳 `false` 時中止，
/// 回傳 [`Error::Cancelled`]。
pub fn build_deck_with_progress(
    inputs: &[PageInput<'_>],
    options: &BuildOptions,
    progress: &mut dyn FnMut(usize) -> bool,
) -> Result<(Deck, BuildReport)> {
    build_deck_with_diagnostics_and_hooks(inputs, options, progress, None, None)
}

/// 診断はページごとに通知する。保存先と元 PDF のページ番号は呼び出し元が管理する。
pub fn build_deck_with_diagnostics(
    inputs: &[PageInput<'_>],
    options: &BuildOptions,
    progress: &mut dyn FnMut(usize) -> bool,
    sink: Option<&mut DiagnosticSink<'_>>,
) -> Result<(Deck, BuildReport)> {
    build_deck_with_diagnostics_and_hooks(inputs, options, progress, sink, None)
}

/// 同 [`build_deck_with_progress`]，另支援傳入自訂複雜背景修補回呼（如 Gemini 雲端修補）。
pub fn build_deck_with_hooks(
    inputs: &[PageInput<'_>],
    options: &BuildOptions,
    progress: &mut dyn FnMut(usize) -> bool,
    custom_inpaint: Option<CustomInpaintHook<'_, '_>>,
) -> Result<(Deck, BuildReport)> {
    build_deck_with_diagnostics_and_hooks(inputs, options, progress, None, custom_inpaint)
}

/// 診断の通知と自訂修補回呼を同時に使う。
pub fn build_deck_with_diagnostics_and_hooks(
    inputs: &[PageInput<'_>],
    options: &BuildOptions,
    progress: &mut dyn FnMut(usize) -> bool,
    mut sink: Option<&mut DiagnosticSink<'_>>,
    mut custom_inpaint: Option<CustomInpaintHook<'_, '_>>,
) -> Result<(Deck, BuildReport)> {
    if inputs.is_empty() {
        return Err(Error::NoPages);
    }

    // 空白範本：只留一頁，其餘頁面靠附加複製。
    let template = Deck::from_package(Package::from_bytes(BLANK_TEMPLATE).map_err(Error::Ooxml)?)
        .map_err(Error::Ooxml)?;
    let mut deck = template.clone();
    deck.keep_only_slide(0).map_err(Error::Ooxml)?;

    let first = &inputs[0];
    let slide_size = SlideSize::from_ratio(first.layout.size_pt.0, first.layout.size_pt.1);
    deck.set_slide_size(slide_size).map_err(Error::Ooxml)?;

    // CJK 字元用的是 `<a:ea>` 而不是 `<a:latin>`。不指定就會落到主題字型，
    // 字高與原稿差約一成。以內文是否以中文為主來決定預設值。
    //
    // 寫死字型名很危險：沒安裝時 PowerPoint 會靜默落到主題字型，等於沒設定。
    // 因此改成偵測系統實際裝了什麼，挑第一個可用的候選。
    let cjk = deck_is_cjk_dominant(inputs);
    let script = deck_cjk_script(inputs);
    let picked = cjk.then(|| fonts::pick_east_asian_for(script)).flatten();
    let east_asian = options
        .east_asian_font_name
        .clone()
        .or_else(|| picked.map(str::to_owned));

    // 中文簡報若沒指定拉丁字型，也用同一個字型 —— Noto Sans CJK 含完整拉丁字形，
    // 整份簡報只用一個字型最接近原稿。
    let latin = if options.font_name == AUTO_FONT {
        picked.unwrap_or(DEFAULT_LATIN_FONT).to_owned()
    } else {
        options.font_name.clone()
    };

    let mut report = BuildReport {
        pages: Vec::with_capacity(inputs.len()),
        slide_size,
    };
    let typography = typography::FontCatalog::load(&latin, options.font_name == AUTO_FONT);

    for (index, input) in inputs.iter().enumerate() {
        if !progress(index) {
            return Err(Error::Cancelled);
        }
        if index > 0 {
            merge::append_slide(&mut deck, &template, 0).map_err(Error::Ooxml)?;
        }
        let mut diagnostics = sink.as_ref().map(|_| PageDiagnostics::new(input.image));
        // 組到這一頁才載入場景，這一頁組完即釋放
        let page_report = match input.scene.map(SceneSource::load) {
            Some(Ok(scene)) => nb3::build_scene_page(
                &mut deck,
                index,
                input,
                &scene,
                &slide_size,
                options,
                east_asian.as_deref(),
                &latin,
                &typography,
                diagnostics.as_mut(),
                custom_inpaint.as_deref_mut(),
            )?,
            Some(Err(reason)) => PageReport {
                source: PageSource::Nb3Fallback(reason),
                ..build_page(
                    &mut deck,
                    index,
                    input,
                    &slide_size,
                    options,
                    east_asian.as_deref(),
                    &latin,
                    &typography,
                    diagnostics.as_mut(),
                    custom_inpaint.as_deref_mut(),
                )?
            },
            None => build_page(
                &mut deck,
                index,
                input,
                &slide_size,
                options,
                east_asian.as_deref(),
                &latin,
                &typography,
                diagnostics.as_mut(),
                custom_inpaint.as_deref_mut(),
            )?,
        };
        if let (Some(sink), Some(diagnostics)) = (&mut sink, &diagnostics) {
            sink(index, diagnostics)?;
        }
        report.pages.push(page_report);
    }

    deck.sync_app_properties().map_err(Error::Ooxml)?;
    Ok((deck, report))
}

#[allow(clippy::too_many_arguments)]
fn build_page(
    deck: &mut Deck,
    index: usize,
    input: &PageInput<'_>,
    slide_size: &SlideSize,
    options: &BuildOptions,
    east_asian_font: Option<&str>,
    latin_font: &str,
    typography: &typography::FontCatalog,
    mut diagnostics: Option<&mut PageDiagnostics>,
    custom_inpaint: Option<CustomInpaintHook<'_, '_>>,
) -> Result<PageReport> {
    let layout = input.layout;
    let (slide_cx, slide_cy) = slide_size.emu();
    let slide_width_pt = slide_cx as f64 / 12_700.0;
    let slide_height_pt = slide_cy as f64 / 12_700.0;

    if layout.size_pt.0 <= 0.0 || layout.size_pt.1 <= 0.0 {
        return Err(Error::BadPageSize(format!("{:?}", layout.size_pt)));
    }
    let scale = slide_width_pt / layout.size_pt.0;
    let image_scale = input.image.width as f64 / layout.size_pt.0;
    let px_to_slide = scale / image_scale.max(f64::EPSILON);

    let plan = protection::plan(layout, input.image, scale);
    let mut report = PageReport {
        skipped_text: plan
            .preserved
            .iter()
            .filter(|region| !region.text.is_empty())
            .count(),
        preserved_text: plan.preserved.clone(),
        ..Default::default()
    };
    if let Some(diagnostics) = &mut diagnostics {
        diagnostics.report.preserved_text = plan.preserved.clone();
        diagnostics.report.protected_boxes_pt = plan
            .protected_boxes
            .iter()
            .copied()
            .map(bbox_array)
            .collect();
    }
    let placement = placement::PlacementMap::new(
        layout,
        input.image,
        &plan.protected_boxes,
        scale,
        slide_width_pt,
        slide_height_pt,
    );
    if let Some(diagnostics) = &mut diagnostics {
        diagnostics.report.placement_regions = placement.diagnostics();
    }

    let mut erase_regions: Vec<EraseRegion> = Vec::new();
    // 保護計画で編集可能と判断した区塊だけを、表・カード・独立文字框に振り分ける。
    let text_blocks: Vec<&Block> = plan.editable.iter().map(|planned| &planned.block).collect();
    let mut consumed = vec![false; text_blocks.len()];

    let base_env = TextEnv {
        scale,
        layout_width_pt: layout.size_pt.0,
        slide_width_pt,
        slide_height_pt,
        latin_font,
        east_asian_font,
        text_autofit: options.text_autofit,
        text_mode: options.text_mode,
        font_size_pt: None,
        bounded: false,
    };
    let env_for = |planned: &protection::PlannedText| TextEnv {
        font_size_pt: planned.font_size_pt,
        bounded: planned.bounded,
        ..base_env
    };

    // ── 1A. 原生表格（layout.tables 與影像正交格線偵測）────────────────────────
    let mut emitted_table_bboxes: Vec<BBox> = Vec::new();
    if options.text_mode != TextMode::Overlay {
        for (tbl_idx, tbl) in layout.tables.iter().enumerate() {
            let shape =
                elements::table_shape_from_layout(tbl, tbl_idx, scale, latin_font, east_asian_font);
            deck.push_table(index, &shape).map_err(Error::Ooxml)?;
            emitted_table_bboxes.push(tbl.bbox);
            for (idx, block) in text_blocks.iter().enumerate() {
                if consumed[idx] {
                    continue;
                }
                let cx = (block.bbox.left + block.bbox.right) / 2;
                let cy = (block.bbox.top + block.bbox.bottom) / 2;
                if cx >= tbl.bbox.left - 4
                    && cx <= tbl.bbox.right + 4
                    && cy >= tbl.bbox.top - 4
                    && cy <= tbl.bbox.bottom + 4
                {
                    consumed[idx] = true;
                }
            }
            if options.text_mode == TextMode::Erase {
                let tbl_px = tbl
                    .bbox
                    .scale(image_scale)
                    .clamp(input.image.width as i64, input.image.height as i64);
                erase_regions.push(EraseRegion::full_box(
                    tbl.bbox,
                    elements::sample_box_outer_bg(input.image, tbl_px),
                ));
            }
        }

        if options.extract_containers {
            let detected_grids = n2p_image::detect_grid_tables(input.image);
            for grid in detected_grids {
                let grid_layout_bbox = BBox::new(
                    (grid.bbox.left as f64 / image_scale).floor() as i64,
                    (grid.bbox.top as f64 / image_scale).floor() as i64,
                    (grid.bbox.right as f64 / image_scale).ceil() as i64,
                    (grid.bbox.bottom as f64 / image_scale).ceil() as i64,
                );
                if emitted_table_bboxes
                    .iter()
                    .any(|b| b.iou(&grid_layout_bbox) > 0.3)
                {
                    continue;
                }
                if let Some((shape, layout_bbox, matched)) = elements::table_shape_from_grid(
                    input.image,
                    &grid,
                    emitted_table_bboxes.len(),
                    &text_blocks,
                    &consumed,
                    image_scale,
                    scale,
                    latin_font,
                    east_asian_font,
                ) {
                    deck.push_table(index, &shape).map_err(Error::Ooxml)?;
                    elements::push_table_header_icons(
                        deck,
                        index,
                        input.image,
                        &grid,
                        &text_blocks,
                        &matched,
                        image_scale,
                        px_to_slide,
                        options.vectorize_objects,
                        emitted_table_bboxes.len(),
                    )?;
                    emitted_table_bboxes.push(layout_bbox);
                    for idx in matched {
                        consumed[idx] = true;
                    }
                    if options.text_mode == TextMode::Erase {
                        erase_regions.push(EraseRegion::full_box(
                            layout_bbox,
                            elements::sample_box_outer_bg(input.image, grid.bbox),
                        ));
                    }
                }
            }
        }
    }

    // ── 1B. 原生 UI 帶框卡片群組（物件模式 + extract_containers）──────────────
    if options.extract_objects
        && options.extract_containers
        && options.text_mode == TextMode::Erase
        && options.erase_background_regions
    {
        let mut active_indices = Vec::new();
        let mut text_bboxes_px = Vec::new();
        for (idx, block) in text_blocks.iter().enumerate() {
            if consumed[idx] || should_skip(block) {
                continue;
            }
            active_indices.push(idx);
            text_bboxes_px.push(
                block
                    .bbox
                    .scale(image_scale)
                    .clamp(input.image.width as i64, input.image.height as i64),
            );
        }

        let containers = n2p_image::detect_ui_containers(input.image, &text_bboxes_px);
        let mut card_count = 0usize;
        for card in containers
            .into_iter()
            .filter(|c| c.kind == ContainerKind::BorderedCard)
        {
            let card_layout_bbox = BBox::new(
                (card.bbox.left as f64 / image_scale).floor() as i64,
                (card.bbox.top as f64 / image_scale).floor() as i64,
                (card.bbox.right as f64 / image_scale).ceil() as i64,
                (card.bbox.bottom as f64 / image_scale).ceil() as i64,
            );
            // 絕不與已建置的原生表格重疊（避免把表格儲存格再包成重複卡片群組）
            let overlaps_table = emitted_table_bboxes.iter().any(|tbl| {
                if tbl.iou(&card_layout_bbox) > 0.05 {
                    return true;
                }
                let ix0 = tbl.left.max(card_layout_bbox.left);
                let iy0 = tbl.top.max(card_layout_bbox.top);
                let ix1 = tbl.right.min(card_layout_bbox.right);
                let iy1 = tbl.bottom.min(card_layout_bbox.bottom);
                if ix1 > ix0 && iy1 > iy0 {
                    let inter = ((ix1 - ix0) * (iy1 - iy0)) as f64;
                    let card_area =
                        (card_layout_bbox.width().max(1) * card_layout_bbox.height().max(1)) as f64;
                    inter / card_area > 0.15
                } else {
                    false
                }
            });
            // 保護した図形・記号を卡片ごと消すと原稿の画素が失われる。
            let overlaps_protected = plan.protected_boxes.iter().any(|bbox| {
                bbox.left < card_layout_bbox.right
                    && card_layout_bbox.left < bbox.right
                    && bbox.top < card_layout_bbox.bottom
                    && card_layout_bbox.top < bbox.bottom
            });
            if overlaps_table || overlaps_protected {
                continue;
            }

            let mut card_text_boxes = Vec::new();
            let mut card_text_px = Vec::new();
            let mut card_consumed_indices = Vec::new();

            for &local_idx in &card.text_indices {
                let Some(&block_idx) = active_indices.get(local_idx) else {
                    continue;
                };
                if consumed[block_idx] {
                    continue;
                }
                let env = env_for(&plan.editable[block_idx]);
                if let Some(analyzed) =
                    analyze_text_block(input.image, text_blocks[block_idx], image_scale, &env)
                {
                    card_text_boxes.push(analyzed.text_box);
                    card_text_px.push(text_bboxes_px[local_idx]);
                    card_consumed_indices.push(block_idx);
                }
            }

            if card_text_boxes.is_empty() {
                continue;
            }

            let icons = elements::extract_card_interior_icons(
                deck,
                index,
                input.image,
                &card,
                &card_text_px,
                px_to_slide,
                options.vectorize_objects,
                card_count,
            )?;
            let group =
                elements::build_card_group(&card, card_count, px_to_slide, icons, card_text_boxes);
            deck.push_group(index, &group).map_err(Error::Ooxml)?;
            card_count += 1;

            for block_idx in card_consumed_indices {
                consumed[block_idx] = true;
                report.text_boxes += 1;
            }

            erase_regions.push(EraseRegion::full_box(
                card_layout_bbox,
                elements::sample_box_outer_bg(input.image, card.bbox),
            ));
        }
    }

    // ── 1C. 其餘獨立文字框 ─────────────────────────────────────────────────
    //
    // 同時記下「真的轉成文字框」的區塊與其擦除範圍。背景擦除只處理這些 ——
    // 沒轉成文字框的區塊（例如只有一個 `◎` 的子彈點）必須留在背景上，
    // 擦掉就等於把原稿的圖示刪了。
    for (block_index, planned) in plan.editable.iter().enumerate() {
        if consumed[block_index] {
            continue;
        }
        let block = &planned.block;
        let env = env_for(planned);
        let analyzed = analyze_text_block(input.image, block, image_scale, &env);
        let text_region = analyzed
            .as_ref()
            .map_or(block.bbox, |analyzed| analyzed.text_region);

        if let Some(diagnostics) = &mut diagnostics {
            diagnostics.report.text_blocks.push(TextDiagnostic {
                block_index,
                source_block_index: planned.source_block_index,
                source_line_indices: planned.source_line_indices.clone(),
                confidence_milli: block
                    .lines
                    .iter()
                    .map(|line| line.confidence_milli)
                    .collect(),
                natural_font_size_pt: natural_font_size(block, scale),
                text: block.text.clone(),
                bbox_pt: bbox_array(block.bbox),
                text_region_pt: bbox_array(text_region),
                line_boxes_pt: block.lines.iter().map(|l| l.bbox.map(bbox_array)).collect(),
                rotation_mdeg: block.rotation_mdeg,
                decision: "skip-empty-or-watermark",
                color: analyzed.as_ref().map(|analyzed| analyzed.color),
                density: analyzed.as_ref().map(|analyzed| analyzed.density),
                output_text_boxes: Vec::new(),
            });
        }
        let Some(analyzed) = analyzed else {
            report.skipped_text += 1;
            continue;
        };
        let AnalyzedTextBlock {
            text_box,
            text_region,
            em_px,
            color: text_color,
            highlight_mask,
            rich,
            ..
        } = analyzed;

        // リッチ段落 (多色・箇条書き・ハイライト) と縦書きは一つの枠に保つ。
        let boxes = if !planned.bounded && !rich && block.direction != TextDirection::VerticalEa {
            observed_line_boxes(
                block,
                &text_box,
                text_region,
                input.image,
                scale,
                image_scale,
            )
            .unwrap_or_else(|| vec![text_box])
        } else {
            vec![text_box]
        };
        let split = boxes.len() > 1;
        for (line_index, mut text_box) in boxes.into_iter().enumerate() {
            let source = if split {
                block.lines[line_index].bbox.unwrap_or(text_region)
            } else {
                text_region
            };
            let continuation = if split {
                block
                    .lines
                    .get(line_index + 1)
                    .and_then(|line| line.bbox.map(|bbox| (line.text(), bbox.scale(image_scale))))
            } else {
                None
            };
            let confidence = block
                .lines
                .get(if split { line_index } else { 0 })
                .and_then(|line| line.confidence_milli);
            if !rich && confidence.is_none_or(|value| value >= 800) {
                typography.apply(
                    &mut text_box,
                    input.image,
                    source.scale(image_scale),
                    scale,
                    image_scale,
                    continuation
                        .as_ref()
                        .map(|(text, bbox)| (text.as_str(), *bbox)),
                );
            }
            let placement_result = if block.direction == TextDirection::VerticalEa {
                None
            } else {
                placement.apply(source, block.rotation_mdeg, &mut text_box)
            };
            let text_box = if options.text_mode == TextMode::Overlay {
                // 疊加式：文字全透明，背景不動
                text_box.text_alpha(0)
            } else if options.text_mode == TextMode::Cover {
                // 取文字框外圍的顏色當底色 —— 那一圈基本上是背景
                let pad_px = (text_box.font_size_pt / scale.max(f64::EPSILON) * image_scale * 0.35)
                    as i64
                    + 3;
                let fill = background_color(input.image, text_region.scale(image_scale), pad_px);
                text_box.fill(fill)
            } else {
                text_box
            };
            deck.push_text_box(index, &text_box).map_err(Error::Ooxml)?;
            report.text_boxes += 1;
            if let Some(diagnostics) = &mut diagnostics {
                diagnostics
                    .report
                    .text_blocks
                    .last_mut()
                    .unwrap()
                    .output_text_boxes
                    .push(diagnostics::OutputTextDiagnostic {
                        text: text_box.text.clone(),
                        rect_pt: [
                            text_box.rect.left_pt,
                            text_box.rect.top_pt,
                            text_box.rect.right_pt,
                            text_box.rect.bottom_pt,
                        ],
                        font_size_pt: text_box.font_size_pt,
                        bold: text_box.bold,
                        color: text_box.color_rgb,
                        latin_font: text_box.font_family.clone(),
                        east_asian_font: text_box.east_asian_font_family.clone(),
                        emphasis_runs: text_box
                            .styled_runs
                            .iter()
                            .map(|r| (r.text.clone(), r.bold))
                            .collect(),
                        placement: placement_result,
                    });
            }
        }
        if let Some(diagnostics) = &mut diagnostics {
            diagnostics.report.text_blocks.last_mut().unwrap().decision = "editable-text";
        }

        // 擦除範圍 = 同一塊「純文字」區域，因此字級、位置、擦除三者一致。
        if options.text_mode == TextMode::Overlay {
            continue;
        }
        erase_regions.extend(block_erase_regions(
            input.image,
            block,
            block_index,
            text_region,
            em_px,
            text_color,
            highlight_mask,
            image_scale,
            options,
            diagnostics.as_deref_mut().map(|d| &mut d.initial_mask),
        ));
    }

    // ── 2. 前景圖片（裁切後置底）───────────────────────────────────────────
    for block in layout.foreground_blocks() {
        let expanded = expand_bbox(block.bbox, FOREGROUND_EXPAND_PX)
            .clamp(input.image.width as i64, input.image.height as i64);
        if expanded.is_empty() {
            continue;
        }
        let crop = input.image.crop(expanded);
        let png = crop.to_png().map_err(|e| Error::Image(e.to_string()))?;
        let rect = ppt_rect(block.bbox, scale);
        deck.insert_picture_at_bottom(index, png, "png", rect, "fg")
            .map_err(Error::Ooxml)?;
        report.pictures += 1;
    }

    // ── 3. 背景 ────────────────────────────────────────────────────────────
    let (background, bg_ext, objects) = prepare_background(
        input,
        options,
        &erase_regions,
        &plan.protected_boxes,
        diagnostics,
        custom_inpaint,
    )?;
    deck.set_background_picture(index, background, bg_ext)
        .map_err(Error::Ooxml)?;
    // 物件置底（在文字之下、背景之上）。
    for (number, object) in objects.into_iter().enumerate() {
        let rect = Rect::ltrb(
            object.layout_ltrb[0] * scale,
            object.layout_ltrb[1] * scale,
            object.layout_ltrb[2] * scale,
            object.layout_ltrb[3] * scale,
        );
        let name = format!("object-{}", number + 1);
        if let Some(svg) = object.svg {
            deck.insert_svg_picture_at_bottom(index, object.png, svg, rect, &name)
                .map_err(Error::Ooxml)?;
        } else {
            deck.insert_picture_at_bottom(index, object.png, "png", rect, &name)
                .map_err(Error::Ooxml)?;
        }
        report.pictures += 1;
    }

    Ok(report)
}

/// 一個文字區塊的擦除範圍：每行一個 `EraseRegion`（不適用逐行時整塊一個）。
///
/// `initial_mask` 有值時，把各行的初始筆畫遮罩併進去（診斷用）。
#[allow(clippy::too_many_arguments)]
fn block_erase_regions(
    image: &RgbImage,
    block: &Block,
    block_index: usize,
    text_region: BBox,
    em_px: f64,
    text_color: [u8; 3],
    highlight_mask: Option<Mask>,
    image_scale: f64,
    options: &BuildOptions,
    mut initial_mask: Option<&mut Mask>,
) -> Vec<EraseRegion> {
    // 複数行を一つの採色範囲にすると、帯の外側や別の見出しが混ざる。
    // 回転文字の行 bbox は回転前の寸法なので、従来の外接矩形を使う。
    let line_regions: Vec<(Option<usize>, BBox)> = if block.rotation_mdeg.abs() < 3_000
        && matches!(options.erase_mode, EraseMode::StrokeMask | EraseMode::Lama)
    {
        block
            .lines
            .iter()
            .enumerate()
            .filter_map(|(index, line)| line.bbox.map(|bbox| (index, bbox)))
            .map(|(index, bbox)| {
                (
                    Some(index),
                    BBox::new(
                        bbox.left.max(text_region.left),
                        bbox.top.max(text_region.top),
                        bbox.right.min(text_region.right),
                        bbox.bottom.min(text_region.bottom),
                    ),
                )
            })
            .filter(|(_, bbox)| !bbox.is_empty())
            .collect()
    } else {
        Vec::new()
    };
    let line_regions = if line_regions.is_empty() {
        vec![(None, text_region)]
    } else {
        line_regions
    };
    let mut highlight_mask = highlight_mask;
    let mut regions = Vec::with_capacity(line_regions.len());
    for (line_index, region) in line_regions {
        let mut mask =
            n2p_image::textmask::analyze_with_line_height(image, region.scale(image_scale), em_px)
                .mask;
        // 行内の蛍光ペンの帯は文字と同時に消す。帯は区塊全体で一枚なので最初の領域に付ける。
        if let Some(highlight) = highlight_mask.take() {
            merge_scaled(&mut mask, &highlight);
        }
        if let Some(initial) = initial_mask.as_deref_mut() {
            merge_scaled(initial, &mask);
        }
        regions.push(EraseRegion {
            block_index,
            line_index,
            region,
            mask,
            expand_px: mask_expand_px(image, region.scale(image_scale), em_px, text_color),
            flat_background: is_flat_background(image, region.scale(image_scale), em_px),
            full_box: None,
        });
    }
    regions
}

/// NB3 用：一個 Vision 區塊 → 文字框與擦除範圍。保護計畫、字型推定、位置補正は使わない
/// （NB3 の文字位置は SVG が決め、Vision の区塊は SVG に無い文字の補い・擦字にだけ使う）。
pub(crate) fn build_text_box_and_erase(
    image: &RgbImage,
    block: &Block,
    image_scale: f64,
    env: &TextEnv<'_>,
    options: &BuildOptions,
) -> Option<(TextBox, Vec<EraseRegion>)> {
    let analyzed = analyze_text_block(image, block, image_scale, env)?;
    let AnalyzedTextBlock {
        text_box,
        text_region,
        em_px,
        color,
        highlight_mask,
        ..
    } = analyzed;
    let erases = block_erase_regions(
        image,
        block,
        0,
        text_region,
        em_px,
        color,
        highlight_mask,
        image_scale,
        options,
        None,
    );
    Some((text_box, erases))
}

/// 一つの文字区塊を解析した結果。
struct AnalyzedTextBlock {
    text_box: TextBox,
    /// 左側の小さな図標を除いた文字領域 (版面座標)。
    text_region: BBox,
    em_px: f64,
    color: [u8; 3],
    density: f64,
    /// 行内の蛍光ペンの帯 (原画像の座標)。
    highlight_mask: Option<Mask>,
    /// 多色・箇条書き・ハイライトなどのリッチ段落を使ったか。
    rich: bool,
}

/// 分析單一文字區塊並建構可編輯 `TextBox`（字色、字重、富文本段落）。
fn analyze_text_block(
    image: &RgbImage,
    block: &Block,
    image_scale: f64,
    env: &TextEnv<'_>,
) -> Option<AnalyzedTextBlock> {
    if should_skip(block) {
        return None;
    }

    let is_vertical = block.direction == TextDirection::VerticalEa;
    let has_structured_bullets = block.lines.iter().any(|l| l.bullet.is_some());

    // 先用幾何判斷把左側的項目符號／小圖示從 bbox 排除，再拿「純文字 bbox」
    // 去算字級、置中與擦除。直排、結構化條列（`<a:buChar>`）、記號保護後的
    // 限制枠與傾斜文字則保留原 `block.bbox`。
    let text_region = if is_vertical
        || has_structured_bullets
        || env.bounded
        || block.rotation_mdeg.abs() >= 3_000
    {
        block.bbox
    } else {
        trim_block_icon(image, block.bbox, image_scale, &block.text)
    };

    let font_size_pt = env
        .font_size_pt
        .unwrap_or_else(|| estimate_font_size(block, env.scale));
    let em_px = font_size_pt / env.scale.max(f64::EPSILON) * image_scale;
    let region_px = text_region.scale(image_scale);

    // 文字區域分析：Otsu ∪ 自適應求筆畫遮罩，同時取得文字色與字重。
    let analysis = n2p_image::textmask::analyze_with_line_height(image, region_px, em_px);

    let rich = elements::analyze_rich_block(
        image,
        block,
        text_region,
        &analysis.mask,
        analysis.color,
        analysis.is_bold,
        em_px,
        font_size_pt,
        image_scale,
        env.text_mode == TextMode::Overlay,
        BULLET_CHARS,
    );

    let text_color = if rich.use_rich {
        rich.dominant_color
    } else {
        analysis.color
    };
    let mut text_box = text_box_for(block, text_region, env, text_color, rich.has_bullets)?;
    text_box = text_box.bold(if rich.use_rich {
        rich.is_bold
    } else {
        analysis.is_bold
    });
    let use_rich = rich.use_rich && !rich.paragraphs.is_empty();
    if use_rich {
        text_box = text_box.rich_paragraphs(rich.paragraphs);
    }

    Some(AnalyzedTextBlock {
        text_box,
        text_region,
        em_px,
        color: text_color,
        density: analysis.density,
        highlight_mask: rich.highlight_mask.filter(|mask| !mask.is_empty()),
        rich: use_rich,
    })
}

/// 左揃えの OCR 段落は、各行の実測位置と局所的な書式を保持する。
/// 中央揃えのフッター、回転文字、観測情報のない provider は従来の段落を使う。
fn observed_line_boxes(
    block: &Block,
    base: &TextBox,
    region: BBox,
    image: &RgbImage,
    scale: f64,
    image_scale: f64,
) -> Option<Vec<TextBox>> {
    if block.lines.len() < 2
        || base.align != Align::Left
        || block.rotation_mdeg.abs() >= 3_000
        || block
            .lines
            .iter()
            .any(|line| line.observation_bbox.is_none() || line.bbox.is_none())
    {
        return None;
    }
    block
        .lines
        .iter()
        .map(|line| {
            let bbox = line.bbox?;
            let bbox = BBox::new(
                bbox.left.max(region.left),
                bbox.top.max(region.top),
                bbox.right.min(region.right),
                bbox.bottom.min(region.bottom),
            );
            if bbox.is_empty() {
                return None;
            }
            let text = strip_leading_bullet(&line.text()).0.to_owned();
            let units = fontsize::full_width_units(&text);
            if units <= 0.0 {
                return None;
            }
            let width = bbox.width() as f64 * scale;
            let size = base.font_size_pt.min(width * 0.9 / units);
            let cy = (bbox.top + bbox.bottom) as f64 * scale / 2.0 + TEXT_DELTA_Y_PT;
            let height =
                ((LINE_SPACING_RATIO + TEXT_SLACK_LINES) * size).max(bbox.height() as f64 * scale);
            let analysis = n2p_image::textmask::analyze_with_line_height(
                image,
                bbox.scale(image_scale),
                base.font_size_pt / scale.max(f64::EPSILON) * image_scale,
            );
            let mut text_box = base.clone();
            text_box.text = text;
            text_box.font_size_pt = size;
            text_box.rect = Rect::ltrb(
                bbox.left as f64 * scale,
                cy - height / 2.0,
                bbox.right as f64 * scale,
                cy + height / 2.0,
            );
            text_box.bold = analysis.is_bold;
            text_box.color_rgb = analysis.color;
            Some(text_box)
        })
        .collect()
}

/// 產生文字框所需的環境資訊（避免參數列過長）。
#[derive(Clone, Copy)]
struct TextEnv<'a> {
    scale: f64,
    layout_width_pt: f64,
    slide_width_pt: f64,
    slide_height_pt: f64,
    latin_font: &'a str,
    east_asian_font: Option<&'a str>,
    text_autofit: bool,
    text_mode: TextMode,
    font_size_pt: Option<f64>,
    bounded: bool,
}

fn text_box_for(
    block: &Block,
    region: BBox,
    env: &TextEnv<'_>,
    text_color: [u8; 3],
    has_structured_bullets: bool,
) -> Option<TextBox> {
    let TextEnv {
        scale,
        layout_width_pt,
        slide_width_pt,
        slide_height_pt,
        latin_font,
        east_asian_font,
        text_autofit,
        text_mode,
        font_size_pt,
        bounded,
    } = *env;
    if should_skip(block) {
        return None;
    }

    let bx1 = region.left as f64;
    let by1 = region.top as f64;
    let bx2 = region.right as f64;
    let by2 = region.bottom as f64;

    let font_size_pt = font_size_pt.unwrap_or_else(|| estimate_font_size(block, scale));
    let is_rotated = block.rotation_mdeg.abs() >= 3_000;

    let left = bx1 * scale;
    let top = by1 * scale + TEXT_DELTA_Y_PT;
    let right = bx2 * scale;
    let bottom = by2 * scale + TEXT_DELTA_Y_PT;

    let (box_width_pt, box_height_pt) = if is_rotated {
        let unrot_w = block
            .lines
            .iter()
            .filter_map(|l| l.bbox.map(|b| b.width() as f64 * scale))
            .fold(0.0_f64, f64::max)
            .max(1.0);
        let unrot_h = block
            .lines
            .iter()
            .filter_map(|l| l.bbox.map(|b| b.height() as f64 * scale))
            .sum::<f64>()
            .max(1.0);
        (unrot_w, unrot_h)
    } else {
        (right - left, bottom - top)
    };
    if box_width_pt <= 0.0 || box_height_pt <= 0.0 {
        return None;
    }

    // 東亞直排（`vert="eaVert"`）：上下多留 `0.4 * font_size_pt` 防止 PowerPoint 截斷「／！」。
    if block.direction == TextDirection::VerticalEa {
        let col_count = block.lines.len().max(1) as f64;
        let max_col_units = block
            .lines
            .iter()
            .map(|l| fontsize::full_width_units(&l.text()))
            .fold(0.0_f64, f64::max)
            .max(fontsize::full_width_units(&block.text) / col_count);
        let needed_height_pt = (max_col_units * font_size_pt).max(box_height_pt);
        let needed_width_pt =
            ((col_count * LINE_SPACING_RATIO + TEXT_SLACK_LINES) * font_size_pt).max(box_width_pt);
        let v_pad = (font_size_pt * 0.4).max(V_PADDING_PT);
        let h_pad = H_PADDING_TITLE_PT;
        let cx = (left + right) / 2.0;
        let cy = (top + bottom) / 2.0;
        let rect = Rect::ltrb(
            (cx - needed_width_pt / 2.0 - h_pad).max(0.0),
            (cy - needed_height_pt / 2.0 - v_pad).max(0.0),
            (cx + needed_width_pt / 2.0 + h_pad).min(slide_width_pt),
            (cy + needed_height_pt / 2.0 + v_pad).min(slide_height_pt),
        );
        if rect.width_pt() <= 0.0 || rect.height_pt() <= 0.0 {
            return None;
        }
        let mut text_box = TextBox::new(
            format!("Block_{}", block.kind.label()),
            block.text.clone(),
            rect,
        )
        .font(latin_font, font_size_pt)
        .color(text_color)
        .align(Align::Center)
        .vertical(true)
        .wrap(n2p_ooxml::Wrap::None);
        text_box.anchor = Anchor::Middle;
        if let Some(ea) = east_asian_font {
            text_box = text_box.east_asian_font(ea);
        }
        if text_autofit {
            text_box = text_box.autofit(AutoFit::Normal);
        }
        return Some(text_box);
    }

    let is_title = block.kind == BlockKind::ParagraphTitle;
    let (alignment, h_padding) = if bounded {
        (Align::Left, 0.0)
    } else if is_rotated {
        (Align::Center, H_PADDING_BODY_PT)
    } else if is_title {
        let explicit = explicit_block_align(block);
        (explicit.unwrap_or(Align::Left), H_PADDING_TITLE_PT)
    } else if has_structured_bullets {
        (Align::Left, H_PADDING_BODY_PT)
    } else {
        (
            body_alignment_with_page(
                block,
                font_size_pt / scale.max(f64::EPSILON),
                layout_width_pt,
            ),
            H_PADDING_BODY_PT,
        )
    };

    // 依「字級 × 行數」重算需要的空間。
    //
    // 不能直接用 bbox 當框：bbox 是貼齊墨跡的，而 PowerPoint 會在第一行上方加行距、
    // 最後一行下方加 descender，所以兩行字的墨跡框裝不下兩行字。字級估得越準，
    // 這個誤差越明顯（文字溢出框外，甚至被折行）。
    let line_count = block.lines.len().max(1) as f64;
    // 用剝掉項目符號後的文字算寬度 —— 否則會把子彈點的寬度算進去，
    // 文字框因此變寬、置中後往左壓到子彈點上。
    // 框寬用「最寬的那一行」，不是所有行的總和 ——
    // 舊版把整段的字數加起來，多行區塊的框會寬到蓋住旁邊的插圖。
    let units = block
        .lines
        .iter()
        .map(|line| fontsize::full_width_units(strip_leading_bullet(&line.text()).0))
        .fold(0.0_f64, f64::max)
        .max(fontsize::full_width_units(strip_leading_bullet(&block.text).0) / line_count);
    let bullet_indent_extra = if has_structured_bullets {
        font_size_pt * 1.35
    } else {
        0.0
    };
    let needed_width_pt = (units * font_size_pt + bullet_indent_extra).max(box_width_pt);
    // 高度取「估算值」與「原 bbox」的較大者：字型的行距比原稿緊時，
    // 純估算會讓框比原稿矮，覆蓋式就會露出下面的原稿文字。
    let needed_height_pt =
        ((line_count * LINE_SPACING_RATIO + TEXT_SLACK_LINES) * font_size_pt).max(box_height_pt);
    // 覆蓋式要把原稿的外框光暈也蓋住，留白稍大一點
    let cover_padding_pt = if text_mode == TextMode::Cover {
        font_size_pt * 0.18
    } else {
        0.0
    };

    let rect = match (alignment, is_title) {
        // 置中的內文：以原 bbox 中心為中心放大
        (Align::Center, _) => {
            let cx = (left + right) / 2.0;
            let cy = (top + bottom) / 2.0;
            let half_w = (needed_width_pt / 2.0) + h_padding;
            let half_h = (needed_height_pt / 2.0) + V_PADDING_PT;
            Rect::ltrb(
                (cx - half_w).max(0.0),
                (cy - half_h).max(0.0),
                (cx + half_w).min(slide_width_pt),
                (cy + half_h).min(slide_height_pt),
            )
        }
        // 靠右的內文（如右下角署名 `—— 某某某`）：右緣貼齊原稿
        (Align::Right, _) => {
            let cy = (top + bottom) / 2.0;
            let half_h = (needed_height_pt / 2.0) + V_PADDING_PT;
            Rect::ltrb(
                (right - needed_width_pt - h_padding * 2.0).max(0.0),
                (cy - half_h).max(0.0),
                right.min(slide_width_pt),
                (cy + half_h).min(slide_height_pt),
            )
        }
        // 靠左的內文：左緣貼齊原稿，垂直仍以原 bbox 中心為中心
        (_, false) => {
            let cy = (top + bottom) / 2.0;
            let half_h = (needed_height_pt / 2.0) + V_PADDING_PT;
            Rect::ltrb(
                left.max(0.0),
                (cy - half_h).max(0.0),
                (left + needed_width_pt + h_padding * 2.0).min(slide_width_pt),
                (cy + half_h).min(slide_height_pt),
            )
        }
        // 標題（MinerU 的 paragraph_title）：保留左緣
        _ => Rect::ltrb(
            left.max(0.0),
            (top - V_PADDING_PT).max(0.0),
            (left + needed_width_pt + h_padding * 2.0).min(slide_width_pt),
            (bottom + needed_height_pt - box_height_pt + V_PADDING_PT).min(slide_height_pt),
        ),
    };
    if rect.width_pt() <= 0.0 || rect.height_pt() <= 0.0 {
        return None;
    }
    // 覆蓋式要在文字周圍多留一點，把原稿的外框光暈一起蓋住
    let rect = Rect::ltrb(
        (rect.left_pt - cover_padding_pt).max(0.0),
        (rect.top_pt - cover_padding_pt).max(0.0),
        (rect.right_pt + cover_padding_pt).min(slide_width_pt),
        (rect.bottom_pt + cover_padding_pt).min(slide_height_pt),
    );
    // 推定した字幅で中央揃えの枠が原稿の位置から離れる場合、元の観測幅に収める。
    // 自動収縮だけでは初回表示で文字がはみ出すため、後段で文字サイズも制限する。
    let constrain_center = !bounded
        && !is_rotated
        && alignment == Align::Center
        && needed_width_pt > box_width_pt + 20.0
        && (rect.left_pt < left - 20.0 || rect.right_pt > right + 20.0);
    let rect = if bounded {
        Rect::ltrb(
            left.max(0.0),
            rect.top_pt,
            right.min(slide_width_pt),
            rect.bottom_pt,
        )
    } else if constrain_center {
        let pad = (font_size_pt * 0.2).clamp(4.0, 8.0);
        Rect::ltrb(
            (left - pad).max(0.0),
            rect.top_pt,
            (right + pad).min(slide_width_pt),
            rect.bottom_pt,
        )
    } else {
        rect
    };

    // 近似字幅と実際の太字・代替フォントの差を見込み、観測幅に 10% の余裕を残す。
    // 中央揃えの拡大を抑えた枠と、記号保護で制限した枠に適用する。
    let font_size_pt = if (constrain_center || bounded) && units > 0.0 {
        let available_width = if bounded {
            rect.width_pt()
        } else {
            box_width_pt
        };
        font_size_pt.min(available_width * 0.9 / units)
    } else {
        font_size_pt
    };
    let mut text_box = TextBox::new(
        format!("Block_{}", block.kind.label()),
        strip_leading_bullet(&block.text).0.to_owned(),
        rect,
    )
    .font(latin_font, font_size_pt)
    .color(text_color)
    .align(alignment)
    // 原稿每個視覺行就是一行：不讓 PowerPoint 重新折行，位置才不會跑掉。
    .wrap(n2p_ooxml::Wrap::None);
    if let Some(ea) = east_asian_font {
        text_box = text_box.east_asian_font(ea);
    }
    if text_autofit || bounded || constrain_center {
        text_box = text_box.autofit(AutoFit::Normal);
    }
    if is_rotated {
        text_box = text_box.rotation(block.rotation_deg());
    }
    Some(text_box)
}

/// 若區塊內行皆明確指定同一種非 `Auto` 對齊，回傳該對齊。
fn explicit_block_align(block: &Block) -> Option<Align> {
    let mut found: Option<Align> = None;
    for line in &block.lines {
        if let Some(a) = elements::map_paragraph_align(line.align) {
            if let Some(prev) = found {
                if prev != a {
                    return Some(prev);
                }
            } else {
                found = Some(a);
            }
        }
    }
    found
}

/// 內文的對齊方式：支援左對齊、右對齊（含多行右齊與單行右半部署名 `——`）、否則置中。
#[cfg_attr(not(test), allow(dead_code))]
fn body_alignment(block: &Block, em: f64) -> Align {
    body_alignment_with_page(block, em, 0.0)
}

fn body_alignment_with_page(block: &Block, em: f64, layout_width_pt: f64) -> Align {
    if let Some(explicit) = explicit_block_align(block) {
        return explicit;
    }
    if block.lines.iter().any(|l| l.bullet.is_some()) {
        return Align::Left;
    }
    let boxes: Vec<BBox> = block.lines.iter().filter_map(|line| line.bbox).collect();
    if boxes.len() < 2 || em <= 0.0 {
        let trimmed = block.text.trim_start();
        let is_attribution =
            trimmed.starts_with("——") || trimmed.starts_with('—') || trimmed.starts_with("--");
        if is_attribution
            && (layout_width_pt <= 0.0 || block.bbox.right as f64 > layout_width_pt * 0.55)
        {
            return Align::Right;
        }
        return Align::Center;
    }
    let spread = |values: &[f64]| {
        let max = values.iter().copied().fold(f64::MIN, f64::max);
        let min = values.iter().copied().fold(f64::MAX, f64::min);
        max - min
    };
    let lefts: Vec<f64> = boxes.iter().map(|b| b.left as f64).collect();
    let rights: Vec<f64> = boxes.iter().map(|b| b.right as f64).collect();
    let centers: Vec<f64> = boxes
        .iter()
        .map(|b| (b.left + b.right) as f64 / 2.0)
        .collect();
    let (left_spread, center_spread, right_spread) =
        (spread(&lefts), spread(&centers), spread(&rights));
    if right_spread <= 1.5 * em && left_spread >= 1.2 * em && right_spread < left_spread {
        Align::Right
    } else if left_spread <= 2.0 * em && center_spread - left_spread >= em {
        Align::Left
    } else {
        Align::Center
    }
}

/// 判斷是否為「裝飾被誤讀成文字」的區塊。
///
/// 條件：去符號後 ≤ 3 個字元、不含中日韓文字，而且所在區域色彩複雜
/// （代表它壓在圖形上，原稿的裝飾本來就會留在背景）。
fn is_decoration_block(image: &RgbImage, region: BBox, image_scale: f64, text: &str) -> bool {
    let display = strip_leading_bullet(text).0.trim();
    let count = display.chars().count();
    if count == 0 || count > 3 || display.chars().any(fontsize::is_full_width) {
        return false;
    }
    let bbox = region
        .scale(image_scale)
        .clamp(image.width as i64, image.height as i64);
    if bbox.is_empty() {
        return false;
    }
    let (diversity, _) = edge_diversity(image, bbox, ERASE_TOLERANCE);
    diversity > 0.35
}

/// 把文字區塊左側的項目符號／小圖示排除，回傳「純文字」的邊界框（layout pt）。
///
/// 兩階段：先用寬度粗估字級，拿它當「圖示最大寬度」去投影找空隙，再用縮小後的
/// 寬度重估字級。這樣字級、置中、擦除三者都對齊同一塊區域。
fn trim_block_icon(image: &RgbImage, bbox: BBox, image_scale: f64, text: &str) -> BBox {
    let units = fontsize::full_width_units(strip_leading_bullet(text).0);
    if units < 0.5 {
        return bbox;
    }
    let prelim_em = (bbox.width() as f64 / units).max(1.0);
    let trimmed = trim_leading_icon(
        image,
        bbox.scale(image_scale),
        prelim_em * image_scale,
        strip_leading_bullet(text).1 > 0.0,
    );
    let trimmed = BBox::new(
        (trimmed.left as f64 / image_scale).round() as i64,
        (trimmed.top as f64 / image_scale).round() as i64,
        (trimmed.right as f64 / image_scale).round() as i64,
        (trimmed.bottom as f64 / image_scale).round() as i64,
    );
    if trimmed.width() >= 3 { trimmed } else { bbox }
}

/// 當作項目符號／裝飾的符號。
///
/// 這些是 Unicode 字元，Vision 會把它們讀成文字，於是同一個子彈點同時存在於
/// 背景圖（原稿的向量圖形）與文字框（我們新增的），看起來就是重疊錯位。
/// 全形標點（`「」`、`，`）**不在**此列 —— 那是內容的一部分。
const BULLET_CHARS: &[char] = &[
    '•', '‧', '∙', '◦', '○', '●', '◎', '◇', '◆', '■', '□', '▪', '▫', '▸', '‣', '⁃', '·', '※', '★',
    '☆', '✓', '✔', '→', '⇒', '➤', '❖', '❚',
];

/// 剝掉行首的項目符號，回傳 `(剩餘文字, 被剝掉的寬度（em）)`。
///
/// 只剝「行首連續的符號 + 空白」，內文的符號不動。
///
/// 回傳的 em 寬度用來決定**擦除要從哪裡開始** —— 原稿的子彈點是背景圖的一部分，
/// 擦掉就沒了，所以擦除範圍必須往右縮。
fn strip_leading_bullet(text: &str) -> (&str, f64) {
    let mut rest = text.trim_start();
    let mut advance = 0.0;
    while let Some(c) = rest.chars().next() {
        if BULLET_CHARS.contains(&c) {
            advance += if fontsize::is_full_width(c) { 1.0 } else { 0.5 };
            rest = &rest[c.len_utf8()..];
        } else if c.is_whitespace() {
            advance += 0.25;
            rest = &rest[c.len_utf8()..];
        } else {
            break;
        }
    }
    (rest, advance)
}

/// 對應 `should_skip_text_block`。
fn should_skip(block: &Block) -> bool {
    if !block.kind.is_text() {
        return true;
    }
    if strip_leading_bullet(&block.text).0.trim().is_empty() {
        // 純符號區塊（例如只有一個 `◎`）：不要產生文字框，讓原稿的圖示留在背景。
        return true;
    }
    // 跳過 NotebookLM 的頁尾水印文字
    if block.kind == BlockKind::Footer && block.text.to_lowercase().contains("notebooklm") {
        return true;
    }
    false
}

/// 估算區塊的字級（點）。
///
/// 三個訊號依可靠度排序，取加權結果：
///
/// 1. **行距**（多行時最穩）：與字形無關，PowerPoint 單行行距約 1.2 em。
/// 2. **字寬**（中文為主時最準）：CJK 等寬全形，一個字就是一個 em。
/// 3. **墨跡高度**（備援）：同一字級下 `一二三` 與 `提學國` 的墨跡差到 40%，
///    因此信心值最低。
///
/// 舊版用 `bbox高度 × 0.75`，對 Vision 的貼齊墨跡框會系統性偏小 30% 以上。
fn estimate_font_size(block: &Block, scale: f64) -> f64 {
    if block.direction == TextDirection::VerticalEa {
        return vertical_font_size(block, scale);
    }
    estimate_font_size_at_least(block, scale, MIN_FONT_SIZE_PT).round()
}

fn natural_font_size(block: &Block, scale: f64) -> f64 {
    if block.direction == TextDirection::VerticalEa {
        return vertical_font_size(block, scale);
    }
    estimate_font_size_at_least(block, scale, 0.5)
}

/// 直排是以欄高 ÷ 字數估字級，並以欄寬設上限。
fn vertical_font_size(block: &Block, scale: f64) -> f64 {
    let height_pt = block.bbox.height().max(1) as f64 * scale;
    let width_pt = block.bbox.width().max(1) as f64 * scale;
    let col_count = block.lines.len().max(1) as f64;
    let units = block
        .lines
        .iter()
        .map(|l| fontsize::full_width_units(&l.text()))
        .fold(0.0_f64, f64::max)
        .max(fontsize::full_width_units(&block.text) / col_count)
        .max(1.0);
    let by_h = height_pt / units;
    let max_by_w = ((width_pt / col_count) * 0.90).max(MIN_FONT_SIZE_PT);
    by_h.min(max_by_w)
        .clamp(MIN_FONT_SIZE_PT, MAX_FONT_SIZE_PT)
        .round()
}

fn estimate_font_size_at_least(block: &Block, scale: f64, minimum: f64) -> f64 {
    // 行距
    let by_pitch = line_pitch_pt(block)
        .map(|pitch| pitch * scale)
        .and_then(|pitch| fontsize::from_line_pitch(pitch, LINE_PITCH_RATIO));

    // 字寬 —— 用最寬的那一行，避免最後一行字少而被低估
    let widest = block
        .lines
        .iter()
        .filter_map(|line| line.bbox.map(|b| (line.text(), b.width() as f64 * scale)))
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    let by_width = widest
        .as_ref()
        .and_then(|(text, width)| fontsize::from_width(text, *width));

    // 墨跡高度：傾斜文字的 block.bbox 高度含 `行寬 × sin(θ)`，改取各行反旋轉後的真實高度平均。
    let line_heights: Vec<f64> = block
        .lines
        .iter()
        .filter_map(|line| line.bbox.map(|b| b.height().max(1) as f64 * scale))
        .collect();
    let ink_height = if block.rotation_mdeg.abs() >= 3_000 && !line_heights.is_empty() {
        line_heights.iter().sum::<f64>() / line_heights.len() as f64
    } else {
        block.bbox.height().max(1) as f64 * scale / block.lines.len().max(1) as f64
    };
    let by_height = fontsize::from_ink_height(
        &block.text,
        ink_height,
        fontsize::ink_ratio_for(&block.text),
    );
    // 當墨跡高度推算的字級異常大於字寬推算值（例如傾斜文字或邊界框垂直膨脹）時，
    // 限制墨跡高度估值的上限，避免拉丁文字被拉大數倍。
    let by_height = match (by_width, by_height) {
        (Some(w), Some(mut h)) if h.em_pt > w.em_pt * 1.35 => {
            h.em_pt = w.em_pt * 1.35;
            Some(h)
        }
        (_, h) => h,
    };

    let em = if fontsize::full_width_ratio(&block.text) >= 0.5 {
        // 中文簡報：字寬幾乎是精確的，不要讓不可靠的墨跡高度把它拉走。
        by_width
            .map(|e| e.em_pt)
            .or_else(|| by_pitch.map(|e| e.em_pt))
            .or_else(|| by_height.map(|e| e.em_pt))
    } else {
        // 拉丁文字：字寬取決於字元組成、墨跡高度取決於有無升降部，兩者都不準。
        // 有行距就信行距，否則取兩者平均。
        by_pitch
            .map(|e| e.em_pt)
            .or_else(|| fontsize::blend(by_width, by_height))
    };

    let em = em
        .unwrap_or(MIN_FONT_SIZE_PT)
        .clamp(minimum, MAX_FONT_SIZE_PT);
    if std::env::var("N2P_DEBUG_FONT").is_ok() {
        eprintln!(
            "[font] {:?} bbox={:?} em={em} units={:.2} lineWidth={:?} pitch={:?} height={:?} text={:?}",
            block.kind,
            block.bbox,
            fontsize::full_width_units(&block.text),
            widest.as_ref().map(|(_, w)| *w),
            by_pitch.map(|e| e.em_pt),
            by_height.map(|e| e.em_pt),
            block.text.chars().take(18).collect::<String>(),
        );
    }
    em
}

/// 相鄰行的垂直間距（取中位數，抗離群）。
fn line_pitch_pt(block: &Block) -> Option<f64> {
    let tops: Vec<f64> = block
        .lines
        .iter()
        .filter_map(|line| line.bbox.map(|b| b.top as f64))
        .collect();
    if tops.len() < 2 {
        return None;
    }
    let mut gaps: Vec<f64> = tops
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|g| *g > 0.5)
        .collect();
    if gaps.is_empty() {
        return None;
    }
    gaps.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    Some(gaps[gaps.len() / 2])
}

fn ppt_rect(bbox: BBox, scale: f64) -> Rect {
    Rect::ltrb(
        bbox.left as f64 * scale,
        bbox.top as f64 * scale,
        bbox.right as f64 * scale,
        bbox.bottom as f64 * scale,
    )
}

fn expand_bbox(bbox: BBox, expand: i64) -> BBox {
    BBox::new(
        bbox.left - expand,
        bbox.top - expand,
        bbox.right + expand,
        bbox.bottom + expand,
    )
}

/// 估計文字區塊的背景色。
///
/// **不能直接用 bbox 內的最常見顏色**：Vision 的框貼齊文字，密集段落裡文字的
/// 面積往往大於空白，主色會變成文字色，後續「與背景不同 = 墨跡」的判斷就整個
/// 反過來。改成從 bbox 往外擴 `pad` 之後再取樣 —— 那一圈基本上是背景。
fn background_color(image: &RgbImage, bbox: BBox, pad: i64) -> [u8; 3] {
    let outer = BBox::new(
        bbox.left - pad,
        bbox.top - pad,
        bbox.right + pad,
        bbox.bottom + pad,
    )
    .clamp(image.width as i64, image.height as i64);
    if outer.is_empty() {
        return [255, 255, 255];
    }
    // 只取「外框減去 bbox」的那一圈。直接用整個外擴矩形不行：文字密集的區塊
    // 即使外擴了，框內仍是文字佔多數，主色會變成文字色。
    let mut counts: std::collections::HashMap<[u8; 3], usize> = std::collections::HashMap::new();
    for y in outer.top..outer.bottom {
        for x in outer.left..outer.right {
            let inside = x >= bbox.left && x < bbox.right && y >= bbox.top && y < bbox.bottom;
            if inside {
                continue;
            }
            *counts.entry(image.pixel(x as u32, y as u32)).or_insert(0) += 1;
        }
    }
    counts
        .into_iter()
        .max_by_key(|(_, n)| *n)
        .map(|(c, _)| c)
        .unwrap_or([255, 255, 255])
}

/// 若區域左側是一個「孤立的窄圖形」（項目符號、小圖示），把它排除在擦除範圍外。
///
/// 判斷依據是**墨跡的水平投影**：原稿的子彈點與文字之間有明顯空隙，而文字本身
/// 字與字相連。所以「最左側的墨跡島寬度 ≤ 1.3 em，且後面接一個 ≥ 0.25 em 的空隙」
/// 就視為圖示，把擦除的左緣移到空隙之後。
///
/// 這比「靠 OCR 有沒有讀到符號」可靠：Vision 有時把 `◎` 讀成文字，有時完全不提，
/// 但幾何上空隙一定在。
fn trim_leading_icon(image: &RgbImage, bbox: BBox, em_px: f64, known_bullet: bool) -> BBox {
    let bbox = bbox.clamp(image.width as i64, image.height as i64);
    if bbox.width() < 3 || bbox.height() < 3 || em_px <= 0.0 || !em_px.is_finite() {
        return bbox;
    }
    let background = background_color(image, bbox, (em_px * 0.5) as i64);
    // 每欄是否有「與背景明顯不同」的像素
    let mut ink = vec![false; bbox.width() as usize];
    for x in bbox.left..bbox.right {
        let mut has_ink = false;
        for y in bbox.top..bbox.bottom {
            let pixel = image.pixel(x as u32, y as u32);
            let distance = pixel
                .iter()
                .zip(background.iter())
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap_or(0);
            if distance > 40 {
                has_ink = true;
                break;
            }
        }
        ink[(x - bbox.left) as usize] = has_ink;
    }

    // 最左側的連續墨跡島
    let Some(first) = ink.iter().position(|v| *v) else {
        return bbox;
    };
    let island_end = ink[first..]
        .iter()
        .position(|v| !*v)
        .map(|p| first + p)
        .unwrap_or(ink.len());
    let island_width = (island_end - first) as f64;
    // 這個簡報的子彈點是約 1.5 em 的圓形圖形，不是窄符號，門檻要放寬。
    if island_width > em_px * 2.5 {
        return bbox; // 太寬，是一整段文字
    }

    // 之後必須有夠寬的空隙才判定為圖示
    let gap_end = ink[island_end..]
        .iter()
        .position(|v| *v)
        .map(|p| island_end + p)
        .unwrap_or(ink.len());
    let gap_width = (gap_end - island_end) as f64;
    // 空隙要夠寬（文字的字距不會這麼大），而且後面要接一大段墨跡。
    if gap_width < em_px * 0.4 || gap_end >= ink.len() {
        return bbox;
    }
    let rest_ink = ink[gap_end..].iter().filter(|v| **v).count() as f64;
    let enough_text = if known_bullet {
        // OCR でも項目記号を確認できた場合、細い本文を画素数で却下しない。
        (ink.len() - gap_end) as f64 >= em_px * 2.0
    } else {
        rest_ink >= em_px * 2.0 && rest_ink > island_width
    };
    if !enough_text {
        return bbox;
    }

    if std::env::var("N2P_DEBUG_TRIM").is_ok() {
        eprintln!(
            "[trim] bbox={:?} em_px={:.1} island={:.0} gap={:.0} gap_end={} bg={:?}",
            bbox, em_px, island_width, gap_width, gap_end, background
        );
    }
    BBox::new(
        bbox.left + gap_end as i64,
        bbox.top,
        bbox.right,
        bbox.bottom,
    )
}

/// 字高超過此值視為大標題。
const LARGE_TEXT_EM_PX: f64 = 46.0;
/// 文字亮度超過此值視為亮字（可能帶暗色投影）。
const LIGHT_TEXT_LUMA: f64 = 160.0;

/// 一個要從背景移除的區域。
/// LaMa 修補時遮罩要往外擴幾個像素。
///
/// 這個值不能大，也不能是 0：
///
/// - **0** → 筆畫的抗鋸齒亮邊沒被遮住，LaMa 補完之後那些亮邊就框出字的
///   輪廓，看起來像留了一層鬼影（CH7 第 9 頁實測）。插值修補反而沒這問題，
///   因為它是用四周像素往外擴散。
/// - **0.25–0.4 個字高** → 連文字光暈整片抹掉，LaMa 只能憑空補一大塊，
///   結果是比周圍亮的模糊色塊，比原本的光暈更明顯（CH7 第 1 頁）。
/// - **3–6 px**（本函式）→ 剛好蓋掉亮邊，光暈本身留著當新文字的自然外光。
///
/// `N2P_GLOW` 可覆寫（除錯用）。
fn mask_expand_px(image: &n2p_core::RgbImage, bbox: BBox, em_px: f64, text_color: [u8; 3]) -> u32 {
    let text_luma = 0.2126 * text_color[0] as f64
        + 0.7152 * text_color[1] as f64
        + 0.0722 * text_color[2] as f64;
    if let Ok(value) = std::env::var("N2P_GLOW") {
        if let Ok(parsed) = value.parse::<f64>() {
            return parsed.round().clamp(0.0, 256.0) as u32;
        }
    }
    if is_flat_background(image, bbox, em_px) {
        // 平坦背景：連柔邊光暈一起擦，插值填色可以補得很乾淨。
        ((em_px * 0.30).round() as u32).clamp(4, 40)
    } else {
        // 有紋理：只擦到抗鋸齒亮邊，光暈留著當新文字的外光。
        if em_px > LARGE_TEXT_EM_PX && text_luma > LIGHT_TEXT_LUMA {
            // 大標題的「亮字 + 暗投影」：投影環隨字級變寬（CH1 第 1 頁 em≈180 px
            // 約 13 px），6 px 蓋不住，修補後會留下字形暗斑。約 0.13 個字高
            // 實測最乾淨；0.22 em 以上 LaMa 會補出灰白雲塊。只限亮字 —— 深色
            // 或彩色字（CH3 第 6 頁銅牌上的紅字）放大後 LaMa 會補出紅斑。
            ((em_px * 0.13).round() as u32).clamp(6, 24)
        } else {
            ((em_px * 0.04).round() as u32).clamp(3, 6)
        }
    }
}

/// 背景是否平坦（色塊、漸層）。只看文字外圍一圈的亮度中位數絕對偏差，
/// 所以旁邊的裝飾（引號、標靶圖案）不會把「平坦藍底」誤判成有紋理。
fn is_flat_background(image: &n2p_core::RgbImage, bbox: BBox, em_px: f64) -> bool {
    let band = (em_px * 0.6).round().max(4.0) as i64;
    n2p_image::textmask::ring_luma_mad(image, bbox, band) < 6.0
}

struct EraseRegion {
    block_index: usize,
    line_index: Option<usize>,
    region: BBox,
    /// 已算好的筆畫遮罩（只含文字筆畫與行內螢光底色）。
    mask: Mask,
    /// 擦除前遮罩要往外擴幾個像素（吃掉抗鋸齒亮邊與光暈）。
    expand_px: u32,
    /// マスク拡張に使った従来のリング判定を診断用に保持する。
    /// 補間の選択には枠内の RGB 分布を使う。
    flat_background: bool,
    /// `Some` は原生表格・卡片として再構築した領域で、枠ごと外周の背景で埋める。
    full_box: Option<ContainerBg>,
}

impl EraseRegion {
    /// 原生表格・卡片として再構築した領域全体を消す。
    fn full_box(region: BBox, outer_bg: ContainerBg) -> Self {
        Self {
            block_index: usize::MAX,
            line_index: None,
            region,
            mask: Mask::new(1, 1),
            expand_px: 0,
            flat_background: false,
            full_box: Some(outer_bg),
        }
    }
}

struct PreparedTextErase {
    block_index: usize,
    line_index: Option<usize>,
    bbox: BBox,
    mask: Mask,
    background: Option<n2p_image::text_inpaint::BackgroundEstimate>,
    ring_flat: bool,
    expand_px: u32,
}

fn prepare_text_erasure(
    source: &RgbImage,
    layout_width: f64,
    mode: EraseMode,
    regions: &[&EraseRegion],
    protected: &Mask,
) -> (Vec<PreparedTextErase>, Mask) {
    let mut all_text = protected.clone();
    let protected_bbox = protected.bbox();
    let scaled: Vec<(BBox, Mask, u32, &EraseRegion)> = regions
        .iter()
        .map(|&region| {
            let mut mask = Mask::new(source.width, source.height);
            merge_scaled(&mut mask, &region.mask);
            subtract_mask(&mut mask, protected, protected_bbox);
            merge_scaled(&mut all_text, &mask);
            let ratio = source.width as f64 / region.mask.width as f64;
            let radius = (region.expand_px as f64 * ratio).round() as u32;
            (
                region
                    .region
                    .scale(source.width as f64 / layout_width)
                    .clamp(source.width as i64, source.height as i64),
                mask,
                radius,
                region,
            )
        })
        .collect();
    let prepared: Vec<PreparedTextErase> = scaled
        .into_iter()
        .map(|(bbox, initial, radius, region)| {
            let background = n2p_image::text_inpaint::estimate_background(source, bbox, &all_text);
            let mut mask = match (&background, mode) {
                (Some(background), EraseMode::Lama) => n2p_image::text_inpaint::expand_mask(
                    source, &initial, &all_text, bbox, radius, background,
                ),
                _ => initial,
            };
            subtract_mask(&mut mask, protected, protected_bbox);
            PreparedTextErase {
                block_index: region.block_index,
                line_index: region.line_index,
                bbox,
                mask,
                background,
                ring_flat: region.flat_background,
                expand_px: if mode == EraseMode::Lama { radius } else { 0 },
            }
        })
        .collect();
    for region in &prepared {
        merge_scaled(&mut all_text, &region.mask);
    }
    (prepared, all_text)
}

/// 表格・卡片の枠全体を消す。外周が平坦なら色で埋め、複雑なら修補に回す。
fn erase_full_box(
    image: &mut RgbImage,
    bbox: BBox,
    outer_bg: &ContainerBg,
    erased_text: &mut Mask,
    page_complex_mask: Option<&mut Mask>,
    engine: Option<&mut n2p_image::Lama>,
) {
    let pad_box = expand_bbox(bbox, 2).clamp(image.width as i64, image.height as i64);
    let box_mask = Mask::from_bbox(image.width, image.height, pad_box);
    mark_bbox(erased_text, pad_box);
    if outer_bg.mad < 8.0 {
        n2p_image::inpaint_mask_color_guarded(image, &box_mask, outer_bg.outer_color, 36);
    } else if let Some(page_complex_mask) = page_complex_mask {
        merge_scaled(page_complex_mask, &box_mask);
    } else if let Some(engine) = engine {
        if let Err(error) = engine.inpaint_mask(image, &box_mask) {
            eprintln!("Warning: LaMa container inpainting failed ({error}); using interpolation");
            n2p_image::inpaint_mask_in_place(
                image,
                &box_mask,
                n2p_image::InpaintMethod::NearestNeighbour,
            );
        }
    } else {
        n2p_image::inpaint_mask_in_place(
            image,
            &box_mask,
            n2p_image::InpaintMethod::NearestNeighbour,
        );
    }
}

/// 整個行程共用的 LaMa 引擎（每頁重載 208 MiB 的模型會間歇性失敗）。
/// `erase_mode` 不是 LaMa 時回傳 `None`；尚未載入時嘗試載入，失敗則內容為 `None`（改用插值）。
pub(crate) fn lama_guard(
    options: &BuildOptions,
) -> Option<std::sync::MutexGuard<'static, Option<n2p_image::Lama>>> {
    let mut guard = (options.erase_mode == EraseMode::Lama).then(|| {
        n2p_image::lama::shared()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    });
    if let Some(guard) = &mut guard
        && guard.is_none()
    {
        // 第一次載入失敗或已被釋放（GUI 在工作之間會釋放）：重新載入
        match n2p_image::Lama::load_default() {
            Ok(engine) => **guard = Some(engine),
            Err(error) => eprintln!(
                "Warning: LaMa unavailable ({error}); using interpolation. Run `n2p models fetch` to download"
            ),
        }
    }
    guard
}

/// 依 `erase_regions` 擦掉 `image` 上的文字（本機流程的去字），回傳已擦除的範圍（`image` 的尺寸）。
///
/// - `layout_width_pt`：版面寬（pt），`erase_regions` 的 `region` 以版面單位記錄。
/// - `protected`：必須留在畫面上的像素（`image` 的尺寸）。去字後從去字前的畫面還原。
///
/// 文字模式不是擦除、或關閉背景擦除時，`image` 不動並回傳空遮罩。
#[allow(clippy::too_many_arguments)]
pub(crate) fn erase_text_regions(
    image: &mut RgbImage,
    layout_width_pt: f64,
    options: &BuildOptions,
    erase_regions: &[EraseRegion],
    protected: &Mask,
    mut diagnostics: Option<&mut PageDiagnostics>,
    custom_inpaint: Option<CustomInpaintHook<'_, '_>>,
    mut engine: Option<&mut n2p_image::Lama>,
) -> Mask {
    // 已擦字／已重建卡片區域（以背景圖當下的尺寸記錄）。SAM 會把文字塗抹塊當成物件，
    // 用這張遮罩把它們濾掉。
    let mut erased_text = Mask::new(image.width, image.height);
    if !(options.erase_background_regions && options.text_mode == TextMode::Erase) {
        return erased_text;
    }
    // 頁面級複雜背景待修補遮罩：若啟用雲端生成式去字，整頁合併只呼叫一次 API。
    let mut page_complex_mask = Mask::new(image.width, image.height);
    let has_custom_inpaint = custom_inpaint.is_some();

    // 保護画素は表格・卡片の消去より前の画像から戻す。
    let original = image.clone();
    // 原生表格・卡片の枠を先に消し、文字の背景推定はその結果から行う。
    let image_scale = image.width as f64 / layout_width_pt;
    for region in erase_regions {
        let Some(outer_bg) = &region.full_box else {
            continue;
        };
        let bbox = region
            .region
            .scale(image_scale)
            .clamp(image.width as i64, image.height as i64);
        if bbox.is_empty() {
            continue;
        }
        erase_full_box(
            image,
            bbox,
            outer_bg,
            &mut erased_text,
            has_custom_inpaint.then_some(&mut page_complex_mask),
            engine.as_deref_mut(),
        );
    }

    let text_regions: Vec<&EraseRegion> = erase_regions
        .iter()
        .filter(|region| region.full_box.is_none())
        .collect();
    let source = image.clone();
    let (regions, all_text) = prepare_text_erasure(
        &source,
        layout_width_pt,
        options.erase_mode,
        &text_regions,
        protected,
    );
    for PreparedTextErase {
        block_index,
        line_index,
        bbox,
        mask,
        background,
        ring_flat,
        expand_px,
    } in regions
    {
        if bbox.is_empty() {
            continue;
        }
        let mut method = "source-preserved-no-background";
        let mut model_error = None;
        match options.erase_mode {
            EraseMode::Flat | EraseMode::Inpaint => mark_bbox(&mut erased_text, bbox),
            EraseMode::StrokeMask | EraseMode::Lama => merge_scaled(&mut erased_text, &mask),
        }
        match options.erase_mode {
            EraseMode::Flat => {
                method = "flat-fill";
                // Python 版行為：整塊填成邊緣主色。
                let (_, fill_color) = edge_diversity(&source, bbox, ERASE_TOLERANCE);
                for y in bbox.top..bbox.bottom {
                    for x in bbox.left..bbox.right {
                        image.set_pixel(x as u32, y as u32, fill_color);
                    }
                }
            }
            EraseMode::Inpaint => {
                method = "rectangle-inpaint";
                // 從四周插值，避免在漸層或雙色背景上留下方塊。
                n2p_image::inpaint_bbox_in_place(
                    image,
                    bbox,
                    n2p_image::InpaintMethod::BackgroundSmooth,
                );
            }
            EraseMode::StrokeMask => {
                // 遮罩在文字階段就算好了，這裡只負責修補文字筆畫。
                if has_custom_inpaint && !background.as_ref().is_some_and(|b| b.flat) {
                    // 雲端生成式修補：整頁合併後只呼叫一次，失敗時再回到本機修補。
                    method = "custom-inpaint";
                    merge_scaled(&mut page_complex_mask, &mask);
                } else if let Some(background) = &background {
                    method = "local-nearest-neighbour";
                    n2p_image::text_inpaint::inpaint_in_place(
                        image, &source, &mask, &all_text, background,
                    );
                }
            }
            EraseMode::Lama => {
                // 平坦背景：插值填色比生成模型乾淨得多。LaMa 在「一大片
                // 純色」上常補出偏暗的雲狀色塊（CH9 第 3 頁實測）。
                let flat = background.as_ref().is_some_and(|b| b.flat);
                let engine = if flat { None } else { engine.as_deref_mut() };
                if !flat && has_custom_inpaint {
                    // 雲端生成式修補：整頁合併後只呼叫一次，失敗時再回到本機修補。
                    method = "custom-inpaint";
                    merge_scaled(&mut page_complex_mask, &mask);
                } else {
                    match engine {
                        Some(engine) => {
                            method = "lama";
                            if let Err(error) = engine.inpaint_mask(image, &mask) {
                                eprintln!(
                                    "Warning: LaMa inpainting failed ({error}); using interpolation"
                                );
                                model_error = Some(error.to_string());
                                method = "source-preserved-no-background";
                                if let Some(background) = &background {
                                    method = "local-nearest-neighbour-after-lama-error";
                                    n2p_image::text_inpaint::inpaint_in_place(
                                        image, &source, &mask, &all_text, background,
                                    );
                                }
                            }
                        }
                        None => {
                            if let Some(background) = &background {
                                method = if background.flat {
                                    "local-nearest-neighbour-flat"
                                } else {
                                    "local-nearest-neighbour-model-unavailable"
                                };
                                n2p_image::text_inpaint::inpaint_in_place(
                                    image, &source, &mask, &all_text, background,
                                );
                            }
                        }
                    }
                }
            }
        }
        if let Some(diagnostics) = &mut diagnostics {
            diagnostics.report.erasures.push(EraseDiagnostic {
                block_index,
                line_index,
                bbox_px: bbox_array(bbox),
                expand_px,
                mask_bbox_px: mask.bbox().map(bbox_array),
                mask_pixels: mask.count(),
                ring_flat,
                sampling_bbox_px: background.as_ref().map(|b| bbox_array(b.sample_bbox)),
                background_color: background.as_ref().map(|b| b.color),
                background_samples: background.as_ref().map_or(0, |b| b.samples),
                local_flat: background.as_ref().is_some_and(|b| b.flat),
                method,
                model_error,
            });
        }
    }

    // 若有頁面級複雜遮罩且設定了雲端生成式修補回呼，整頁一次執行；失敗則回退本機修補。
    if !page_complex_mask.is_empty()
        && let Some(hook) = custom_inpaint
        && let Err(error) = hook(image, &page_complex_mask)
    {
        eprintln!("Warning: custom inpainting failed ({error}); using local inpainting");
        if let Some(engine) = engine {
            if let Err(lama_err) = engine.inpaint_mask(image, &page_complex_mask) {
                eprintln!("Warning: LaMa inpainting failed ({lama_err}); using interpolation");
                n2p_image::inpaint_mask_in_place(
                    image,
                    &page_complex_mask,
                    n2p_image::InpaintMethod::BackgroundSmooth,
                );
            }
        } else {
            n2p_image::inpaint_mask_in_place(
                image,
                &page_complex_mask,
                n2p_image::InpaintMethod::BackgroundSmooth,
            );
        }
    }

    // 矩形消去モードも含め、画像に残すと決めた画素を確実に維持する。
    if let Some(bbox) = protected.bbox() {
        for y in bbox.top..bbox.bottom {
            for x in bbox.left..bbox.right {
                if protected.get(x as u32, y as u32) {
                    image.set_pixel(x as u32, y as u32, original.pixel(x as u32, y as u32));
                }
            }
        }
    }
    subtract_mask(&mut erased_text, protected, protected.bbox());
    erased_text
}

fn prepare_background(
    input: &PageInput<'_>,
    options: &BuildOptions,
    erase_regions: &[EraseRegion],
    protected_boxes: &[BBox],
    mut diagnostics: Option<&mut PageDiagnostics>,
    custom_inpaint: Option<CustomInpaintHook<'_, '_>>,
) -> Result<(Vec<u8>, &'static str, Vec<ExtractedObject>)> {
    let layout = input.layout;
    let mut image = match options.background_resolution {
        BackgroundResolution::FullImage => input.image.clone(),
        BackgroundResolution::PageSize => resize_to(
            input.image,
            layout.size_pt.0.round().max(1.0) as u32,
            layout.size_pt.1.round().max(1.0) as u32,
        )?,
    };

    let mut engine_guard = lama_guard(options);
    if let Some(diagnostics) = &mut diagnostics {
        diagnostics.report.lama_status = match &engine_guard {
            Some(guard) if guard.is_some() => "loaded",
            Some(_) => "unavailable",
            None => "not-requested",
        }
        .to_owned();
    }

    let mut protected = Mask::new(image.width, image.height);
    for bbox in protected_boxes {
        mark_bbox(
            &mut protected,
            bbox.scale(image.width as f64 / layout.size_pt.0),
        );
    }
    let mut erased_text = erase_text_regions(
        &mut image,
        layout.size_pt.0,
        options,
        erase_regions,
        &protected,
        diagnostics.as_deref_mut(),
        custom_inpaint,
        engine_guard.as_mut().and_then(|guard| guard.as_mut()),
    );

    let objects = if options.extract_objects
        && options.text_mode == TextMode::Erase
        && options.erase_background_regions
    {
        // LaMa 的塗抹會略超出遮罩，排除區多留一圈（高解析度約 8 px）。
        let grow = ((image.width as f64 * 0.003).round() as u32).max(2);
        erased_text.dilate(env_px("N2P_EXCLUDE_GROW", grow));
        let lama = engine_guard.as_mut().and_then(|guard| guard.as_mut());
        let mut excluded_objects = erased_text.clone();
        merge_scaled(&mut excluded_objects, &protected);
        extract_objects(
            &mut image,
            layout.size_pt.0,
            &excluded_objects,
            lama,
            options.vectorize_objects,
        )?
    } else {
        Vec::new()
    };

    if let Some(diagnostics) = diagnostics {
        diagnostics.erasure_mask = erased_text;
        diagnostics.preserved_mask = protected;
        diagnostics.background = Some(image.clone());
    }
    let allow_smart_jpeg = options.background_resolution == BackgroundResolution::FullImage
        && options.smart_jpeg_background;
    let (bg_bytes, bg_ext) = elements::encode_background_image(&image, allow_smart_jpeg)?;
    Ok((bg_bytes, bg_ext, objects))
}

/// 切出來的一個獨立物件：帶透明度的 PNG（與選填 SVG 向量圖）及版面座標（pt）。
struct ExtractedObject {
    png: Vec<u8>,
    svg: Option<Vec<u8>>,
    /// 版面座標（pt）的 left/top/right/bottom。
    layout_ltrb: [f64; 4],
}

/// 在（已擦字的）背景上找獨立物件，切成反混色透明 PNG（與選填 SVG），並把它們從背景擦掉。
///
/// - 平坦底色頁面：與底色不同的連通區塊（確定性、免模型），擦除時直接填底色。
/// - 其他頁面：MobileSAM 自動分割（需 `n2p models fetch`），擦除時交給 LaMa。
///   `erased_text` 用來濾掉文字擦除後的塗抹塊與已重建卡片。
fn extract_objects(
    image: &mut RgbImage,
    layout_width_pt: f64,
    erased_text: &Mask,
    lama: Option<&mut n2p_image::Lama>,
    vectorize_objects: bool,
) -> Result<Vec<ExtractedObject>> {
    let flat_color = n2p_image::flat_background_color(image, &n2p_image::ObjectOptions::default());
    let detected: Vec<(BBox, Mask)> = match flat_color {
        Some(_) => {
            n2p_image::find_flat_background_objects(image, &n2p_image::ObjectOptions::default())
                .into_iter()
                .map(|o| (o.bbox, o.mask))
                .collect()
        }
        None => {
            let mut guard = n2p_image::sam::shared()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if guard.is_none() {
                *guard = n2p_image::sam::Sam::load_default().ok();
            }
            match guard.as_mut() {
                Some(sam) => {
                    let proposals = n2p_image::propose_foreground_boxes(image, Some(erased_text));
                    let options = n2p_image::sam::SamOptions {
                        exclude: Some(erased_text),
                        extra_boxes: &proposals,
                        ..n2p_image::sam::SamOptions::default()
                    };
                    sam.segment(image, &options)
                        .map_err(|e| Error::Image(e.to_string()))?
                        .into_iter()
                        .map(|o| (o.bbox, o.mask))
                        .collect()
                }
                None => {
                    static WARNED: std::sync::Once = std::sync::Once::new();
                    WARNED.call_once(|| {
                        eprintln!(
                            "Warning: SAM unavailable; object extraction is skipped on non-flat backgrounds. Run `n2p models fetch` to download"
                        );
                    });
                    Vec::new()
                }
            }
        }
    };
    if detected.is_empty() {
        return Ok(Vec::new());
    }
    let px_per_layout = image.width as f64 / layout_width_pt;
    let mut extracted = Vec::with_capacity(detected.len());
    let mut union = Mask::new(image.width, image.height);
    let mut erase_targets: Vec<(BBox, Mask)> = Vec::with_capacity(detected.len());

    for (raw_bbox, raw_mask) in &detected {
        // 非平坦背景（SAM 256×144 低解析度上採樣）在切圖前先做全解析度 1px 邊界精修，
        // 背景擦除仍合併原始 SAM 遮罩（raw ∪ refined）以連同物件外圍柔光一併清乾淨。
        let (cut_bbox, cut_mask) = if flat_color.is_none() {
            n2p_image::refine_object_mask(image, raw_mask, *raw_bbox)
                .unwrap_or_else(|| (*raw_bbox, raw_mask.clone()))
        } else {
            (*raw_bbox, raw_mask.clone())
        };

        let pad = 2i64;
        let crop_box = expand_bbox(cut_bbox, pad).clamp(image.width as i64, image.height as i64);
        let (png, rgba) = n2p_image::rgba_cutout_unmixed(image, &cut_mask, crop_box, flat_color);
        let svg = if vectorize_objects {
            n2p_image::trace_rgba_to_svg(&rgba)
        } else {
            None
        };

        extracted.push(ExtractedObject {
            png,
            svg,
            layout_ltrb: [
                crop_box.left as f64 / px_per_layout,
                crop_box.top as f64 / px_per_layout,
                crop_box.right as f64 / px_per_layout,
                crop_box.bottom as f64 / px_per_layout,
            ],
        });

        let mut combined_mask = raw_mask.clone();
        for y in cut_bbox.top as u32..cut_bbox.bottom as u32 {
            for x in cut_bbox.left as u32..cut_bbox.right as u32 {
                if cut_mask.get(x, y) {
                    combined_mask.set(x, y, true);
                }
            }
        }
        let combined_bbox = BBox::new(
            raw_bbox.left.min(cut_bbox.left),
            raw_bbox.top.min(cut_bbox.top),
            raw_bbox.right.max(cut_bbox.right),
            raw_bbox.bottom.max(cut_bbox.bottom),
        );
        for y in combined_bbox.top as u32..combined_bbox.bottom as u32 {
            for x in combined_bbox.left as u32..combined_bbox.right as u32 {
                if combined_mask.get(x, y) {
                    union.set(x, y, true);
                }
            }
        }
        erase_targets.push((combined_bbox, combined_mask));
    }

    // 從背景擦掉。物件的柔邊、光暈與投影比偵測門檻淡，只擦遮罩本身會留下殘影。
    // - 平坦底色：6 px 就夠，直接填底色。
    // - 非平坦背景：縮小膨脹半徑至頁寬 0.35%（5–12 px）。
    //   只有極平滑小區塊（outer_bg.mad < 4.8 且 <= 140,000 px）逐件用色彩護欄填補；
    //   其餘紋理／實景／大塊一律交由 LaMa 修補，絕不把多物件聯集成全頁 BackgroundSmooth
    //   （避免外環取樣為空退回純白或把木紋背景糊成灰霧）。
    let grow = if flat_color.is_some() {
        6
    } else {
        ((image.width as f64 * 0.0035).round() as u32).clamp(5, 12)
    };
    let grow = env_px("N2P_OBJECT_GROW", grow);
    if let Some(color) = flat_color {
        union.dilate(grow);
        for y in 0..image.height {
            for x in 0..image.width {
                if union.get(x, y) {
                    image.set_pixel(x, y, color);
                }
            }
        }
    } else {
        let mut smooth_small: Vec<(Mask, [u8; 3])> = Vec::new();
        let mut complex_targets: Vec<(BBox, Mask, [u8; 3])> = Vec::new();
        let mut complex_union = Mask::new(image.width, image.height);

        for (bbox, mask) in &erase_targets {
            let outer_bg = elements::sample_box_outer_bg(image, *bbox);
            let mut obj_mask = mask.clone();
            obj_mask.dilate(grow);
            if outer_bg.mad < 4.8 && obj_mask.count() <= 140_000 {
                smooth_small.push((obj_mask, outer_bg.color));
            } else {
                for y in bbox.top as u32..bbox.bottom as u32 {
                    for x in bbox.left as u32..bbox.right as u32 {
                        if mask.get(x, y) {
                            complex_union.set(x, y, true);
                        }
                    }
                }
                complex_targets.push((*bbox, obj_mask, outer_bg.color));
            }
        }

        for (obj_mask, ref_bg) in &smooth_small {
            n2p_image::inpaint_mask_color_guarded(image, obj_mask, *ref_bg, 32);
        }
        if !complex_union.is_empty() {
            complex_union.dilate(grow);
            let lama_ok = match lama {
                Some(engine) => match engine.inpaint_mask(image, &complex_union) {
                    Ok(()) => true,
                    Err(error) => {
                        eprintln!(
                            "Warning: LaMa inpainting failed ({error}); using per-object color-guarded inpainting"
                        );
                        false
                    }
                },
                None => false,
            };
            if !lama_ok {
                for (_, obj_mask, ref_bg) in &complex_targets {
                    n2p_image::inpaint_mask_color_guarded(image, obj_mask, *ref_bg, 42);
                }
            }
        }
    }
    Ok(extracted)
}

/// 除錯用：以環境變數覆寫像素數。
fn env_px(name: &str, fallback: u32) -> u32 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(fallback)
}

/// 在 `target` 標記一個矩形。
fn mark_bbox(target: &mut Mask, bbox: BBox) {
    let bbox = bbox.clamp(target.width as i64, target.height as i64);
    for y in bbox.top..bbox.bottom {
        for x in bbox.left..bbox.right {
            target.set(x as u32, y as u32, true);
        }
    }
}

/// 把 `source` 併入 `target`；兩者尺寸不同時（背景圖縮成頁面尺寸）按比例對應。
fn merge_scaled(target: &mut Mask, source: &Mask) {
    let Some(bbox) = source.bbox() else {
        return;
    };
    if source.width == target.width && source.height == target.height {
        for y in bbox.top as u32..bbox.bottom as u32 {
            for x in bbox.left as u32..bbox.right as u32 {
                if source.get(x, y) {
                    target.set(x, y, true);
                }
            }
        }
        return;
    }
    let (rx, ry) = (
        source.width as f64 / target.width as f64,
        source.height as f64 / target.height as f64,
    );
    let left = (bbox.left as f64 / rx).floor() as u32;
    let top = (bbox.top as f64 / ry).floor() as u32;
    let right = ((bbox.right as f64 / rx).ceil() as u32).min(target.width);
    let bottom = ((bbox.bottom as f64 / ry).ceil() as u32).min(target.height);
    for y in top..bottom {
        let sy = (((y as f64 + 0.5) * ry) as u32).min(source.height - 1);
        for x in left..right {
            let sx = (((x as f64 + 0.5) * rx) as u32).min(source.width - 1);
            if source.get(sx, sy) {
                target.set(x, y, true);
            }
        }
    }
}

fn subtract_mask(target: &mut Mask, excluded: &Mask, bbox: Option<BBox>) {
    let Some(bbox) = bbox else {
        return;
    };
    for y in bbox.top..bbox.bottom {
        for x in bbox.left..bbox.right {
            if excluded.get(x as u32, y as u32) {
                target.set(x as u32, y as u32, false);
            }
        }
    }
}

/// 用 Lanczos3 縮放（對應 Pillow 的 `Image.LANCZOS`）。
fn resize_to(image: &RgbImage, width: u32, height: u32) -> Result<RgbImage> {
    if image.width == width && image.height == height {
        return Ok(image.clone());
    }
    let buffer = image::RgbImage::from_raw(image.width, image.height, image.data.clone())
        .ok_or_else(|| Error::Image("Failed to create image buffer".into()))?;
    let resized = image::imageops::resize(
        &buffer,
        width,
        height,
        image::imageops::FilterType::Lanczos3,
    );
    RgbImage::from_raw(width, height, resized.into_raw()).map_err(|e| Error::Image(e.to_string()))
}

/// 便利函式：把一組頁面直接輸出成單一 PPTX 檔。
pub fn build_to_file(
    inputs: &[PageInput<'_>],
    out: impl AsRef<std::path::Path>,
    options: &BuildOptions,
) -> Result<BuildReport> {
    let (deck, report) = build_deck(inputs, options)?;
    deck.save(out).map_err(Error::Ooxml)?;
    Ok(report)
}

/// 讀取內嵌範本（供測試與診斷）。
pub fn blank_template() -> Result<Deck> {
    Deck::from_package(Package::from_bytes(BLANK_TEMPLATE).map_err(Error::Ooxml)?)
        .map_err(Error::Ooxml)
}

#[cfg(test)]
mod tests {
    use super::*;
    use n2p_layout::{Line, Span};

    struct PlacementOutput {
        text: String,
        rect_pt: [f64; 4],
        font_size_pt: f64,
    }

    fn constrained_outputs(image: &RgbImage, block: Block) -> Vec<PlacementOutput> {
        let layout = LayoutPage {
            size_pt: (960.0, 540.0),
            blocks: vec![block],
            ..Default::default()
        };
        let mut outputs = Vec::new();
        build_deck_with_diagnostics(
            &[PageInput {
                layout: &layout,
                image,
                scene: None,
            }],
            &BuildOptions {
                text_mode: TextMode::Overlay,
                font_name: "Arial".into(),
                ..Default::default()
            },
            &mut |_| true,
            Some(&mut |_, diagnostics| {
                // 診断を通して最終的に出力される枠と字級を検証する。
                for entry in &diagnostics.report.text_blocks {
                    for output in &entry.output_text_boxes {
                        outputs.push(PlacementOutput {
                            text: output.text.clone(),
                            rect_pt: output.rect_pt,
                            font_size_pt: output.font_size_pt,
                        });
                    }
                }
                Ok(())
            }),
        )
        .unwrap();
        outputs
    }

    fn draw_frame(image: &mut RgbImage, bbox: BBox, filled: bool) {
        for y in bbox.top..bbox.bottom {
            for x in bbox.left..bbox.right {
                if filled
                    || x < bbox.left + 2
                    || x >= bbox.right - 2
                    || y < bbox.top + 2
                    || y >= bbox.bottom - 2
                {
                    image.set_pixel(x as u32, y as u32, [180, 200, 220]);
                }
            }
        }
    }

    #[test]
    fn rectangle_constraints_keep_cell_text_inside_its_border() {
        let mut image = RgbImage::filled(960, 540, [255; 3]);
        draw_frame(&mut image, BBox::new(40, 50, 205, 90), false);
        let mut block = Block::new(BlockKind::Text, BBox::new(50, 58, 195, 82));
        block.text = "Cell contents".into();
        let outputs = constrained_outputs(&image, block);
        assert_eq!(outputs.len(), 1);
        let rect = outputs[0].rect_pt;
        assert!(outputs[0].font_size_pt * LINE_PITCH_RATIO <= rect[3] - rect[1] + 0.01);
        assert!(
            rect[0] >= 42.0 && rect[1] >= 52.0 && rect[2] <= 203.0 && rect[3] <= 88.0,
            "{rect:?}"
        );
    }

    #[test]
    fn rectangle_constraints_keep_observed_lines_inside_a_callout() {
        let mut image = RgbImage::filled(960, 540, [255; 3]);
        draw_frame(&mut image, BBox::new(40, 50, 230, 110), true);
        let mut block = Block::new(BlockKind::Text, BBox::new(50, 58, 220, 102));
        block.text = "A long description\nshort".into();
        block.lines = [
            ("A long description", BBox::new(50, 58, 220, 76)),
            ("short", BBox::new(50, 84, 110, 102)),
        ]
        .into_iter()
        .map(|(text, bbox)| Line {
            spans: vec![Span {
                text: Some(text.into()),
                image_path: None,
                ..Default::default()
            }],
            bbox: Some(bbox),
            observation_bbox: Some(bbox),
            confidence_milli: Some(950),
            ..Default::default()
        })
        .collect();
        let outputs = constrained_outputs(&image, block);
        assert_eq!(outputs.len(), 2);
        assert_eq!(outputs[0].text, "A long description");
        assert_eq!(outputs[1].text, "short");
        for output in outputs {
            assert!(
                output.rect_pt[1] >= 52.0 && output.rect_pt[3] <= 108.0,
                "{:?}",
                output.rect_pt
            );
        }
    }

    #[test]
    fn rectangle_constraints_keep_text_away_from_an_adjacent_shape() {
        let mut image = RgbImage::filled(960, 540, [255; 3]);
        draw_frame(&mut image, BBox::new(200, 50, 260, 100), true);
        let mut block = Block::new(BlockKind::Text, BBox::new(50, 58, 195, 82));
        block.text = "Adjacent text".into();
        let outputs = constrained_outputs(&image, block);
        assert_eq!(outputs.len(), 1);
        assert!(outputs[0].rect_pt[2] <= 198.0, "{:?}", outputs[0].rect_pt);
    }

    #[test]
    fn text_beside_a_protected_symbol_fits_without_powerpoint_autofit() {
        let mut block = Block::new(BlockKind::Text, BBox::new(100, 100, 220, 140));
        block.text = "変更不可 （X）".to_owned();
        let env = TextEnv {
            scale: 1.0,
            layout_width_pt: 960.0,
            slide_width_pt: 960.0,
            slide_height_pt: 540.0,
            latin_font: "Arial",
            east_asian_font: None,
            text_autofit: false,
            text_mode: TextMode::Erase,
            font_size_pt: Some(24.0),
            bounded: true,
        };
        let text_box = text_box_for(&block, block.bbox, &env, [0; 3], false).unwrap();
        assert!(
            text_box.font_size_pt * fontsize::full_width_units(&block.text)
                <= text_box.rect.width_pt() * 0.91
        );
    }
    fn page() -> LayoutPage {
        LayoutPage {
            size_pt: (960.0, 540.0),
            blocks: vec![
                Block {
                    kind: BlockKind::ParagraphTitle,
                    bbox: BBox::new(60, 30, 660, 80),
                    text: "標題".into(),
                    lines: vec![Line {
                        spans: vec![Span {
                            text: Some("標題".into()),
                            image_path: None,
                            ..Default::default()
                        }],
                        bbox: None,
                        ..Default::default()
                    }],
                    rotation_mdeg: 0,
                    direction: Default::default(),
                    font_hint: None,
                },
                Block {
                    kind: BlockKind::Text,
                    bbox: BBox::new(60, 200, 660, 260),
                    text: "內文".into(),
                    lines: vec![Line {
                        spans: vec![Span {
                            text: Some("內文".into()),
                            image_path: None,
                            ..Default::default()
                        }],
                        bbox: None,
                        ..Default::default()
                    }],
                    rotation_mdeg: 0,
                    direction: Default::default(),
                    font_hint: None,
                },
            ],
            ..Default::default()
        }
    }

    fn erase_fixture(background: RgbImage, boxes: &[BBox], ink: [u8; 3]) {
        let mut source = background.clone();
        let mut mask = Mask::new(source.width, source.height);
        for bbox in boxes {
            for y in bbox.top..bbox.bottom {
                for x in bbox.left..bbox.right {
                    if (x - bbox.left) % 12 < 3 {
                        mask.set(x as u32, y as u32, true);
                        source.set_pixel(x as u32, y as u32, ink);
                    }
                }
            }
        }
        let region = BBox::new(
            boxes.iter().map(|b| b.left).min().unwrap(),
            boxes.iter().map(|b| b.top).min().unwrap(),
            boxes.iter().map(|b| b.right).max().unwrap(),
            boxes.iter().map(|b| b.bottom).max().unwrap(),
        );
        let layout = LayoutPage {
            size_pt: (source.width as f64, source.height as f64),
            blocks: Vec::new(),
            ..Default::default()
        };
        let input = PageInput {
            layout: &layout,
            image: &source,
            scene: None,
        };
        let options = BuildOptions {
            erase_mode: EraseMode::Lama,
            background_resolution: BackgroundResolution::FullImage,
            smart_jpeg_background: false,
            ..Default::default()
        };
        let regions = [EraseRegion {
            block_index: 0,
            line_index: None,
            region,
            mask,
            expand_px: 8,
            flat_background: true,
            full_box: None,
        }];
        let (png, _, _) = prepare_background(&input, &options, &regions, &[], None, None).unwrap();
        let actual = RgbImage::from_png_bytes(&png).unwrap();
        for y in 0..background.height {
            for x in 0..background.width {
                assert_eq!(actual.pixel(x, y), background.pixel(x, y), "({x}, {y})");
            }
        }
    }

    #[test]
    fn restores_two_line_banner_without_importing_white_page() {
        for scale in [1, 2] {
            let mut background = RgbImage::filled(240 * scale, 160 * scale, [255; 3]);
            for y in 120 * scale..160 * scale {
                for x in 0..background.width {
                    background.set_pixel(x, y, [12, 30, 54]);
                }
            }
            erase_fixture(
                background,
                &[
                    BBox::new(16, 124, 224, 136).scale(scale as f64),
                    BBox::new(16, 144, 224, 156).scale(scale as f64),
                ],
                [255; 3],
            );
        }
    }

    #[test]
    fn restores_light_card_without_importing_dark_frame() {
        let mut background = RgbImage::filled(240, 160, [12, 30, 54]);
        for y in 50..145 {
            for x in 30..210 {
                background.set_pixel(x, y, [232, 242, 248]);
            }
        }
        erase_fixture(
            background,
            &[
                BBox::new(38, 54, 202, 66),
                BBox::new(38, 74, 202, 86),
                BBox::new(38, 94, 202, 106),
                BBox::new(38, 114, 202, 126),
            ],
            [10; 3],
        );
    }

    #[test]
    fn tilted_latin_block_does_not_inflate_font_size() {
        // 等軸圖（約 -28°）上的英文標籤：軸對齊 bbox 高度達 55 pt，
        // 但反旋轉後行寬 80 pt、行高 21 pt → 推算字級不應被拉大到標題級（> 18 pt）。
        let mut block = Block::new(BlockKind::Text, BBox::new(660, 345, 740, 400));
        block.text = "Diagram Label".into();
        block.rotation_mdeg = -28_300;
        block.lines = vec![Line {
            spans: vec![Span {
                text: Some("Diagram Label".into()),
                image_path: None,
                ..Default::default()
            }],
            bbox: Some(BBox::new(660, 362, 740, 383)),
            ..Default::default()
        }];
        let em = estimate_font_size(&block, 720.0 / 1376.0);
        assert!(
            (8.0..=11.0).contains(&em),
            "傾斜英文標籤字級應維持小字（8~11 pt），實際 {em}"
        );
    }

    #[test]
    fn font_size_uses_line_width_for_chinese() {
        // 8 個全形字、框寬 336 pt → em 應約 42 pt，而不是舊公式的 336*0.75=252
        let mut block = Block::new(BlockKind::Text, BBox::new(0, 0, 336, 50));
        block.text = "提升學生正向幸福".into();
        block.lines = vec![n2p_layout::Line {
            spans: vec![n2p_layout::Span {
                text: Some(block.text.clone()),
                image_path: None,
                ..Default::default()
            }],
            bbox: Some(BBox::new(0, 0, 336, 50)),
            ..Default::default()
        }];
        let size = estimate_font_size(&block, 1.0);
        assert!((size - 42.0).abs() <= 1.0, "應約 42 pt，實際 {size}");
    }

    #[test]
    fn font_size_uses_line_pitch_for_multiline() {
        // 三行、行距 60 pt → em 應約 50 pt（60 / 1.2）
        let mut block = Block::new(BlockKind::Text, BBox::new(0, 0, 400, 160));
        block.text = "第一行\n第二行\n第三行".into();
        block.lines = (0..3)
            .map(|i| n2p_layout::Line {
                spans: vec![n2p_layout::Span {
                    text: Some(["第一行", "第二行", "第三行"][i].to_string()),
                    image_path: None,
                    ..Default::default()
                }],
                bbox: Some(BBox::new(0, i as i64 * 60, 150, i as i64 * 60 + 50)),
                ..Default::default()
            })
            .collect();
        let size = estimate_font_size(&block, 1.0);
        assert!((size - 50.0).abs() <= 2.0, "應約 50 pt，實際 {size}");
    }

    fn block_with_lines(boxes: &[(i64, i64)]) -> Block {
        let mut block = Block::new(BlockKind::Text, BBox::new(0, 0, 600, 200));
        block.lines = boxes
            .iter()
            .enumerate()
            .map(|(i, &(left, right))| n2p_layout::Line {
                spans: vec![n2p_layout::Span {
                    text: Some("字".repeat(((right - left) / 20) as usize)),
                    image_path: None,
                    ..Default::default()
                }],
                bbox: Some(BBox::new(left, i as i64 * 24, right, i as i64 * 24 + 20)),
                ..Default::default()
            })
            .collect();
        block
    }

    #[test]
    fn ragged_right_paragraph_is_left_aligned() {
        // 左緣齊、右緣參差（含子彈點後內縮 1 個字的續行）
        let block = block_with_lines(&[(100, 180), (100, 500), (120, 360)]);
        assert_eq!(body_alignment(&block, 20.0), Align::Left);
    }

    #[test]
    fn centered_lines_stay_centered() {
        // 中心對齊、左緣相差 6 個字
        let block = block_with_lines(&[(100, 500), (220, 380), (160, 440)]);
        assert_eq!(body_alignment(&block, 20.0), Align::Center);
    }

    #[test]
    fn single_or_same_width_lines_stay_centered() {
        assert_eq!(
            body_alignment(&block_with_lines(&[(100, 400)]), 20.0),
            Align::Center
        );
        // 等寬行：左緣與中心一樣齊，分不出來 → 維持原本的置中
        let block = block_with_lines(&[(100, 400), (102, 401)]);
        assert_eq!(body_alignment(&block, 20.0), Align::Center);
    }

    #[test]
    fn font_size_is_clamped_to_sane_range() {
        let mut block = Block::new(BlockKind::Text, BBox::new(0, 0, 2, 2));
        block.text = "x".into();
        block.lines = vec![n2p_layout::Line {
            spans: vec![n2p_layout::Span {
                text: Some("x".into()),
                image_path: None,
                ..Default::default()
            }],
            bbox: Some(BBox::new(0, 0, 2, 2)),
            ..Default::default()
        }];
        let size = estimate_font_size(&block, 1.0);
        assert!(size >= MIN_FONT_SIZE_PT, "實際 {size}");
        assert!(size <= MAX_FONT_SIZE_PT);
    }

    #[test]
    fn footer_watermark_is_skipped() {
        let mut block = Block::new(BlockKind::Footer, BBox::new(0, 0, 10, 10));
        block.text = "Made with NotebookLM".into();
        assert!(should_skip(&block));
        block.text = "第 1 頁".into();
        assert!(!should_skip(&block));
    }

    #[test]
    fn empty_text_is_skipped() {
        let block = Block::new(BlockKind::Text, BBox::new(0, 0, 10, 10));
        assert!(should_skip(&block));
    }

    #[test]
    fn blank_template_is_usable() {
        let deck = blank_template().unwrap();
        assert_eq!(deck.slide_count().unwrap(), 1);
        let names = n2p_ooxml::slide::shape_names(&deck.slide(0).unwrap()).unwrap();
        assert!(names.is_empty(), "範本不應含任何形狀，實際 {names:?}");
    }

    #[test]
    fn merge_scaled_maps_a_mask_onto_a_smaller_canvas() {
        let mut source = Mask::new(800, 400);
        for y in 200..280 {
            for x in 200..600 {
                source.set(x, y, true);
            }
        }
        let mut target = Mask::new(400, 200);
        merge_scaled(&mut target, &source);
        assert_eq!(target.bbox(), Some(BBox::new(100, 100, 300, 140)));
        assert_eq!(target.count(), 200 * 40);
    }

    fn page_with_square() -> RgbImage {
        let mut image = RgbImage::filled(1920, 1080, [250, 240, 210]);
        for y in 600..800 {
            for x in 1400..1600 {
                image.set_pixel(x, y, [180, 90, 40]);
            }
        }
        image
    }

    #[test]
    fn extract_objects_turns_a_standalone_shape_into_a_picture_below_the_text() {
        let layout = page();
        let image = page_with_square();
        let inputs = vec![PageInput {
            layout: &layout,
            image: &image,
            scene: None,
        }];
        let options = BuildOptions {
            extract_objects: true,
            ..BuildOptions::default()
        };
        let (deck, report) = build_deck(&inputs, &options).unwrap();

        assert_eq!(report.pages[0].pictures, 1);
        // 物件在最底層（文字之下）
        let doc = deck.slide(0).unwrap();
        let kinds = n2p_ooxml::slide::shape_kinds(&doc).unwrap();
        assert_eq!(kinds, vec!["p:pic", "p:sp", "p:sp"], "實際 {kinds:?}");
    }

    #[test]
    fn objects_are_not_extracted_unless_requested() {
        let layout = page();
        let image = page_with_square();
        let inputs = vec![PageInput {
            layout: &layout,
            image: &image,
            scene: None,
        }];
        let (_, report) = build_deck(&inputs, &BuildOptions::default()).unwrap();
        assert_eq!(report.pages[0].pictures, 0);
    }

    #[test]
    fn builds_one_slide_per_page_with_text_and_background() {
        let layout = page();
        let image = RgbImage::filled(1920, 1080, [240, 240, 240]);
        let inputs = vec![
            PageInput {
                layout: &layout,
                image: &image,
                scene: None,
            },
            PageInput {
                layout: &layout,
                image: &image,
                scene: None,
            },
        ];
        let (deck, report) = build_deck(&inputs, &BuildOptions::default()).unwrap();

        assert_eq!(deck.slide_count().unwrap(), 2);
        assert_eq!(report.pages.len(), 2);
        assert_eq!(report.pages[0].text_boxes, 2);
        assert_eq!(report.slide_size, SlideSize::Screen16x9);

        for index in 0..2 {
            let doc = deck.slide(index).unwrap();
            assert!(
                n2p_ooxml::slide::background(&doc).is_some(),
                "第 {index} 頁應有背景"
            );
            let names = n2p_ooxml::slide::shape_names(&doc).unwrap();
            assert_eq!(
                names,
                vec![
                    "Block_paragraph_title".to_string(),
                    "Block_text".to_string()
                ]
            );
            assert!(n2p_ooxml::slide::background_blip_rid(&doc).is_some());
        }
    }

    #[test]
    fn foreground_blocks_become_pictures_below_text() {
        let layout = LayoutPage {
            size_pt: (960.0, 540.0),
            blocks: vec![
                Block::new(BlockKind::Text, BBox::new(10, 10, 100, 40)),
                Block::new(BlockKind::Image, BBox::new(200, 200, 400, 400)),
            ],
            ..Default::default()
        };
        let image = RgbImage::filled(1920, 1080, [120, 130, 140]);
        let (deck, report) = build_deck(
            &[PageInput {
                layout: &layout,
                image: &image,
                scene: None,
            }],
            &BuildOptions::default(),
        )
        .unwrap();

        assert_eq!(report.pages[0].pictures, 1);
        let doc = deck.slide(0).unwrap();
        let kinds = n2p_ooxml::slide::shape_kinds(&doc).unwrap();
        assert_eq!(
            kinds.first(),
            Some(&"p:pic"),
            "圖片應在最底層，實際 {kinds:?}"
        );
    }

    #[test]
    fn inpaint_erase_preserves_coloured_background_better_than_flat_fill() {
        // 重現第 1 頁的白斑：文字只有一部分壓在藍色方塊上，其餘在白色背景上。
        // 邊緣像素以白色居多 → 純色填色會整塊填白，把藍色方塊挖出一個白洞。
        let mut image = RgbImage::filled(400, 200, [255, 255, 255]);
        let blue = [80u8, 150, 220];
        for y in 60..140 {
            for x in 100..200 {
                image.set_pixel(x, y, blue);
            }
        }
        let text_bbox = BBox::new(150, 80, 300, 120);
        // 黑色「文字」只出現在藍色方塊內的那一段
        for y in 85..115 {
            for x in 155..195 {
                image.set_pixel(x, y, [0, 0, 0]);
            }
        }

        let mut block = Block::new(BlockKind::Text, text_bbox);
        block.text = "文字文字文字".into();
        block.lines = vec![n2p_layout::Line {
            spans: vec![n2p_layout::Span {
                text: Some(block.text.clone()),
                image_path: None,
                ..Default::default()
            }],
            bbox: Some(text_bbox),
            ..Default::default()
        }];
        let layout = LayoutPage {
            size_pt: (400.0, 200.0),
            blocks: vec![block],
            ..Default::default()
        };
        let base = BuildOptions {
            background_resolution: BackgroundResolution::FullImage,
            text_mode: TextMode::Erase,
            ..Default::default()
        };

        let background_of = |mode: EraseMode| -> RgbImage {
            let options = BuildOptions {
                erase_mode: mode,
                ..base.clone()
            };
            let (deck, _) = build_deck(
                &[PageInput {
                    layout: &layout,
                    image: &image,
                    scene: None,
                }],
                &options,
            )
            .unwrap();
            let media = deck
                .package()
                .part_names()
                .find(|p| p.starts_with("ppt/media/"))
                .expect("應有背景影像")
                .to_owned();
            RgbImage::from_png_bytes(deck.package().part(&media).unwrap()).unwrap()
        };

        let flat = background_of(EraseMode::Flat);
        let inpainted = background_of(EraseMode::Inpaint);

        // 兩者都必須把黑字弄掉
        assert!(
            flat.pixel(175, 100)[0] > 100,
            "Flat 應移除黑字，實際 {:?}",
            flat.pixel(175, 100)
        );
        assert!(
            inpainted.pixel(175, 100)[0] > 100,
            "Inpaint 應移除黑字，實際 {:?}",
            inpainted.pixel(175, 100)
        );

        // 關鍵差異：該處真正的背景是藍色，插值版本應接近它，填色版本會填成白色
        let distance = |a: [u8; 3], b: [u8; 3]| -> i32 {
            a.iter()
                .zip(b.iter())
                .map(|(x, y)| (*x as i32 - *y as i32).abs())
                .max()
                .unwrap()
        };
        let flat_pixel = flat.pixel(175, 100);
        let inpainted_pixel = inpainted.pixel(175, 100);
        assert!(
            distance(inpainted_pixel, blue) < distance(flat_pixel, blue),
            "插值應更接近背景藍：inpaint={inpainted_pixel:?} flat={flat_pixel:?} 藍={blue:?}"
        );
        assert!(
            distance(flat_pixel, blue) > 60,
            "這個情境下 Flat 應該明顯偏離藍色（重現白斑），實際 {flat_pixel:?}"
        );
    }

    /// 在區域內畫出「像文字」的垂直細條紋（實心方塊屬於低頻，不會被遮罩判為筆畫）。
    fn draw_glyph_stripes(image: &mut RgbImage, bbox: BBox, color: [u8; 3]) {
        for y in bbox.top..bbox.bottom {
            for x in bbox.left..bbox.right {
                if (x - bbox.left) % 24 < 3 {
                    image.set_pixel(x as u32, y as u32, color);
                }
            }
        }
    }

    /// 區域平均亮度，用來判斷「筆畫有沒有被擦掉」。
    fn mean_luma(image: &RgbImage, bbox: BBox) -> f64 {
        let mut sum = 0f64;
        let mut count = 0f64;
        for y in bbox.top..bbox.bottom {
            for x in bbox.left..bbox.right {
                let p = image.pixel(x as u32, y as u32);
                sum += 0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64;
                count += 1.0;
            }
        }
        sum / count.max(1.0)
    }

    #[test]
    fn bullet_only_block_is_skipped_and_left_in_background() {
        // 第 7 頁的 `◎`：Vision 把它讀成一個獨立文字區塊。
        // 它應該被跳過（不產生文字框），而且**不能被擦除** —— 原稿的圖示要留在背景。
        let mut bullet = Block::new(BlockKind::Text, BBox::new(100, 100, 120, 130));
        bullet.text = "◎".into();
        bullet.lines = vec![n2p_layout::Line {
            spans: vec![n2p_layout::Span {
                text: Some("◎".into()),
                image_path: None,
                ..Default::default()
            }],
            bbox: Some(bullet.bbox),
            ..Default::default()
        }];
        let mut body = Block::new(BlockKind::Text, BBox::new(200, 100, 380, 140));
        body.text = "差異的根源".into();
        body.lines = vec![n2p_layout::Line {
            spans: vec![n2p_layout::Span {
                text: Some("差異的根源".into()),
                image_path: None,
                ..Default::default()
            }],
            bbox: Some(body.bbox),
            ..Default::default()
        }];

        let layout = LayoutPage {
            size_pt: (400.0, 200.0),
            blocks: vec![bullet, body],
            ..Default::default()
        };
        let mut image = RgbImage::filled(400, 200, [255, 255, 255]);
        // 子彈點位置畫一個紅色圓（模擬原稿的圖示）
        for y in 100..130 {
            for x in 100..120 {
                image.set_pixel(x, y, [200, 40, 40]);
            }
        }
        // 內文位置畫「像文字」的細條紋
        let text_bbox = BBox::new(205, 105, 375, 135);
        draw_glyph_stripes(&mut image, text_bbox, [0, 0, 0]);

        let options = BuildOptions {
            background_resolution: BackgroundResolution::FullImage,
            text_mode: TextMode::Erase,
            ..Default::default()
        };
        let (deck, report) = build_deck(
            &[PageInput {
                layout: &layout,
                image: &image,
                scene: None,
            }],
            &options,
        )
        .unwrap();

        assert_eq!(report.pages[0].text_boxes, 1, "只有內文該變成文字框");
        assert_eq!(report.pages[0].skipped_text, 1, "純符號區塊應被跳過");

        let media = deck
            .package()
            .part_names()
            .find(|p| p.starts_with("ppt/media/"))
            .unwrap()
            .to_owned();
        let background = RgbImage::from_png_bytes(deck.package().part(&media).unwrap()).unwrap();

        // 圖示必須原樣保留
        assert_eq!(
            background.pixel(110, 115),
            [200, 40, 40],
            "子彈點圖示不該被擦除"
        );
        // 內文的筆畫必須被擦掉（用平均亮度判斷，單點可能剛好落在條紋間隙）
        assert!(
            mean_luma(&background, text_bbox) > mean_luma(&image, text_bbox) + 20.0,
            "內文筆畫應被擦除：擦除前 {:.0}、擦除後 {:.0}",
            mean_luma(&image, text_bbox),
            mean_luma(&background, text_bbox)
        );
    }

    #[test]
    fn leading_bullet_is_stripped_from_text_but_kept_on_background() {
        let mut block = Block::new(BlockKind::Text, BBox::new(100, 100, 400, 140));
        block.text = "◎ 差異的根源".into();
        block.lines = vec![n2p_layout::Line {
            spans: vec![n2p_layout::Span {
                text: Some(block.text.clone()),
                image_path: None,
                ..Default::default()
            }],
            bbox: Some(block.bbox),
            ..Default::default()
        }];
        let layout = LayoutPage {
            size_pt: (400.0, 200.0),
            blocks: vec![block],
            ..Default::default()
        };
        // 幾何要接近真實比例：子彈點約 1 em、間隙約 0.5 em。
        // 這個區塊的 em 粗估為 (400-100)/5 = 60 px。
        let mut image = RgbImage::filled(400, 200, [255, 255, 255]);
        for y in 100..140 {
            for x in 100..160 {
                image.set_pixel(x, y, [200, 40, 40]); // 子彈點（1 em）
            }
        }
        let text_bbox = BBox::new(190, 100, 395, 140);
        draw_glyph_stripes(&mut image, text_bbox, [0, 0, 0]); // 文字（間隙 0.5 em）

        let options = BuildOptions {
            background_resolution: BackgroundResolution::FullImage,
            text_mode: TextMode::Erase,
            ..Default::default()
        };
        let (deck, _) = build_deck(
            &[PageInput {
                layout: &layout,
                image: &image,
                scene: None,
            }],
            &options,
        )
        .unwrap();

        // 文字框不該含子彈點字元
        let names = n2p_ooxml::slide::text_shapes(&deck.slide(0).unwrap()).unwrap();
        assert_eq!(names.len(), 1);
        assert_eq!(names[0].text, "差異的根源", "行首符號應被剝掉");

        let media = deck
            .package()
            .part_names()
            .find(|p| p.starts_with("ppt/media/"))
            .unwrap()
            .to_owned();
        let background = RgbImage::from_png_bytes(deck.package().part(&media).unwrap()).unwrap();
        assert_eq!(
            background.pixel(130, 120),
            [200, 40, 40],
            "擦除要從文字起點開始，子彈點必須留在背景"
        );
        assert!(
            mean_luma(&background, text_bbox) > mean_luma(&image, text_bbox) + 20.0,
            "文字筆畫應被擦除：擦除前 {:.0}、擦除後 {:.0}",
            mean_luma(&image, text_bbox),
            mean_luma(&background, text_bbox)
        );
    }

    #[test]
    fn cover_mode_leaves_the_background_untouched() {
        // 覆蓋式的架構優點：背景圖完全不動，所以圖示、裝飾不可能被破壞。
        let mut block = Block::new(BlockKind::Text, BBox::new(100, 100, 300, 140));
        block.text = "測試文字".into();
        block.lines = vec![n2p_layout::Line {
            spans: vec![n2p_layout::Span {
                text: Some(block.text.clone()),
                image_path: None,
                ..Default::default()
            }],
            bbox: Some(block.bbox),
            ..Default::default()
        }];
        let layout = LayoutPage {
            size_pt: (400.0, 200.0),
            blocks: vec![block],
            ..Default::default()
        };
        let mut image = RgbImage::filled(400, 200, [255, 255, 255]);
        for y in 100..140 {
            for x in 100..300 {
                image.set_pixel(x, y, [0, 0, 0]);
            }
        }

        let options = BuildOptions {
            background_resolution: BackgroundResolution::FullImage,
            text_mode: TextMode::Cover,
            ..Default::default()
        };
        let (deck, _) = build_deck(
            &[PageInput {
                layout: &layout,
                image: &image,
                scene: None,
            }],
            &options,
        )
        .unwrap();

        let media = deck
            .package()
            .part_names()
            .find(|p| p.starts_with("ppt/media/"))
            .unwrap()
            .to_owned();
        let background = RgbImage::from_png_bytes(deck.package().part(&media).unwrap()).unwrap();
        assert_eq!(background, image, "覆蓋式不該改動背景任何一個像素");

        // 但文字框本身要帶底色，否則原稿文字會露出來
        let doc = deck.slide(0).unwrap();
        let sp = doc
            .root
            .path(&["p:sld", "p:cSld", "p:spTree"])
            .unwrap()
            .elements("p:sp")
            .next()
            .unwrap();
        assert!(
            sp.path(&["p:spPr", "a:solidFill"]).is_some(),
            "覆蓋式的文字框必須有不透明底色"
        );
    }

    #[test]
    fn low_contrast_text_is_erased_not_skipped() {
        // CH7 第 3 頁的失敗案例：白字壓在淺色木地板上，對比很低。
        // 舊版「顏色距離」在這裡失效，只好退回透明文字；改用
        // Otsu ∪ 自適應之後應該能直接把筆畫擦掉。
        let mut block = Block::new(BlockKind::Text, BBox::new(100, 100, 300, 140));
        block.text = "測試文字".into();
        block.lines = vec![n2p_layout::Line {
            spans: vec![n2p_layout::Span {
                text: Some(block.text.clone()),
                image_path: None,
                ..Default::default()
            }],
            bbox: Some(block.bbox),
            ..Default::default()
        }];
        let layout = LayoutPage {
            size_pt: (400.0, 200.0),
            blocks: vec![block],
            ..Default::default()
        };

        // 淺色背景 + 只亮一點點的「文字」條紋
        let mut image = RgbImage::filled(400, 200, [150, 145, 140]);
        draw_glyph_stripes(&mut image, BBox::new(100, 100, 300, 140), [205, 200, 195]);
        let before = image.clone();
        let text_bbox = BBox::new(100, 100, 300, 140);

        let options = BuildOptions {
            background_resolution: BackgroundResolution::FullImage,
            text_mode: TextMode::Erase,
            ..Default::default()
        };
        let (deck, _) = build_deck(
            &[PageInput {
                layout: &layout,
                image: &image,
                scene: None,
            }],
            &options,
        )
        .unwrap();

        let media = deck
            .package()
            .part_names()
            .find(|p| p.starts_with("ppt/media/"))
            .unwrap()
            .to_owned();
        let background = RgbImage::from_png_bytes(deck.package().part(&media).unwrap()).unwrap();

        assert_ne!(background, before, "低對比文字也應該被擦除");
        assert!(
            mean_luma(&background, text_bbox) < mean_luma(&before, text_bbox) - 5.0,
            "筆畫應被抹掉：擦除前 {:.0}、擦除後 {:.0}",
            mean_luma(&before, text_bbox),
            mean_luma(&background, text_bbox)
        );

        // 文字框不該是透明的 —— 這次是真的把它換掉了
        let xml =
            String::from_utf8_lossy(&n2p_ooxml::xml::to_bytes(&deck.slide(0).unwrap()).unwrap())
                .to_string();
        assert!(!xml.contains("<a:alpha val=\"0\"/>"), "不該設為透明文字");
    }

    #[test]
    fn text_is_erased_when_background_is_downscaled_to_page_size() {
        // 預設背景解析度會把頁面影像縮成頁面尺寸；筆畫遮罩卻是用原圖尺寸算的。
        // 沒換算時遮罩座標全部落在影像外，文字一個像素都不會被擦掉。
        let mut block = Block::new(BlockKind::Text, BBox::new(100, 100, 300, 140));
        block.text = "測試文字".into();
        block.lines = vec![n2p_layout::Line {
            spans: vec![n2p_layout::Span {
                text: Some(block.text.clone()),
                image_path: None,
                ..Default::default()
            }],
            bbox: Some(block.bbox),
            ..Default::default()
        }];
        let layout = LayoutPage {
            size_pt: (400.0, 200.0),
            blocks: vec![block],
            ..Default::default()
        };
        // 原圖是頁面的 2 倍
        let background_color = [150u8, 145, 140];
        let mut image = RgbImage::filled(800, 400, background_color);
        draw_glyph_stripes(&mut image, BBox::new(200, 200, 600, 280), [250, 250, 250]);

        let options = BuildOptions {
            background_resolution: BackgroundResolution::PageSize,
            text_mode: TextMode::Erase,
            ..Default::default()
        };
        let (deck, _) = build_deck(
            &[PageInput {
                layout: &layout,
                image: &image,
                scene: None,
            }],
            &options,
        )
        .unwrap();
        let media = deck
            .package()
            .part_names()
            .find(|p| p.starts_with("ppt/media/"))
            .unwrap()
            .to_owned();
        let background = RgbImage::from_png_bytes(deck.package().part(&media).unwrap()).unwrap();
        assert_eq!((background.width, background.height), (400, 200));

        let plain = RgbImage::filled(400, 200, background_color);
        let text_bbox = BBox::new(100, 100, 300, 140);
        let residual = mean_luma(&background, text_bbox) - mean_luma(&plain, text_bbox);
        assert!(
            residual.abs() < 4.0,
            "筆畫應被擦掉，殘留亮度差 {residual:.1}"
        );
    }

    #[test]
    fn empty_input_is_rejected() {
        assert!(matches!(
            build_deck(&[], &BuildOptions::default()),
            Err(Error::NoPages)
        ));
    }

    #[test]
    fn full_image_background_keeps_resolution() {
        let layout = page();
        let image = RgbImage::filled(1920, 1080, [1, 2, 3]);
        let options = BuildOptions {
            background_resolution: BackgroundResolution::FullImage,
            erase_background_regions: false,
            ..Default::default()
        };
        let (deck, _) = build_deck(
            &[PageInput {
                layout: &layout,
                image: &image,
                scene: None,
            }],
            &options,
        )
        .unwrap();
        let media = deck
            .package()
            .part_names()
            .find(|p| p.starts_with("ppt/media/"))
            .expect("應有背景影像")
            .to_owned();
        let bytes = deck.package().part(&media).unwrap();
        let decoded = RgbImage::from_png_bytes(bytes).unwrap();
        assert_eq!((decoded.width, decoded.height), (1920, 1080));
    }

    #[test]
    fn vertical_cjk_block_emits_ea_vert_text_box() {
        let mut block = Block::new(BlockKind::Text, BBox::new(80, 60, 120, 260));
        block.text = "「直排測試！」".into();
        block.direction = TextDirection::VerticalEa;
        block.lines = vec![Line {
            spans: vec![Span::text_only(block.text.clone())],
            bbox: Some(block.bbox),
            ..Default::default()
        }];
        let layout = LayoutPage {
            size_pt: (400.0, 300.0),
            blocks: vec![block],
            ..Default::default()
        };
        let mut image = RgbImage::filled(400, 300, [250, 250, 250]);
        draw_glyph_stripes(&mut image, BBox::new(82, 65, 118, 255), [20, 20, 20]);

        let (deck, report) = build_deck(
            &[PageInput {
                layout: &layout,
                image: &image,
                scene: None,
            }],
            &BuildOptions::default(),
        )
        .unwrap();
        assert_eq!(report.pages[0].text_boxes, 1);
        let xml =
            String::from_utf8(n2p_ooxml::xml::to_bytes(&deck.slide(0).unwrap()).unwrap()).unwrap();
        assert!(
            xml.contains("vert=\"eaVert\""),
            "直排文字框應含 vert=\"eaVert\""
        );
    }

    #[test]
    fn right_aligned_attribution_and_bullets_emit_expected_xml() {
        let mut bullets = Block::new(BlockKind::Text, BBox::new(60, 80, 420, 180));
        bullets.text = "• 第一點\n續行內容\n• 第二點".into();
        bullets.lines = vec![
            Line {
                spans: vec![Span::text_only("• 第一點")],
                bbox: Some(BBox::new(60, 80, 360, 105)),
                bullet: Some('•'),
                ..Default::default()
            },
            Line {
                spans: vec![Span::text_only("續行內容")],
                bbox: Some(BBox::new(85, 112, 320, 137)),
                is_continuation: true,
                ..Default::default()
            },
            Line {
                spans: vec![Span::text_only("• 第二點")],
                bbox: Some(BBox::new(60, 145, 340, 170)),
                bullet: Some('•'),
                ..Default::default()
            },
        ];

        let mut quote = Block::new(BlockKind::Text, BBox::new(560, 420, 880, 450));
        quote.text = "—— 某某作者".into();
        quote.lines = vec![Line {
            spans: vec![Span::text_only("—— 某某作者")],
            bbox: Some(quote.bbox),
            ..Default::default()
        }];

        let layout = LayoutPage {
            size_pt: (960.0, 540.0),
            blocks: vec![bullets, quote],
            ..Default::default()
        };
        let image = RgbImage::filled(960, 540, [255, 255, 255]);
        let (deck, report) = build_deck(
            &[PageInput {
                layout: &layout,
                image: &image,
                scene: None,
            }],
            &BuildOptions::default(),
        )
        .unwrap();
        assert_eq!(report.pages[0].text_boxes, 2);
        let xml =
            String::from_utf8(n2p_ooxml::xml::to_bytes(&deck.slide(0).unwrap()).unwrap()).unwrap();
        assert!(xml.contains("<a:buChar char=\"•\"/>"), "應輸出原生項目符號");
        assert!(xml.contains("<a:br/>"), "續行應在同一段落以 <a:br/> 分隔");
        assert!(xml.contains("algn=\"r\""), "右下署名應靠右對齊");
        assert!(!xml.contains("• 第一點"), "行首圓點不應與 buChar 重複");
    }

    #[test]
    fn inline_highlight_emits_highlight_xml_and_erases_yellow_bar() {
        let mut block = Block::new(BlockKind::Text, BBox::new(60, 100, 340, 140));
        block.text = "普通重點詞語".into();
        block.lines = vec![Line {
            spans: vec![
                Span {
                    text: Some("普通".into()),
                    bbox: Some(BBox::new(60, 100, 140, 140)),
                    ..Default::default()
                },
                Span {
                    text: Some("重點".into()),
                    bbox: Some(BBox::new(140, 100, 240, 140)),
                    highlight: Some([255, 240, 80]),
                    ..Default::default()
                },
                Span {
                    text: Some("詞語".into()),
                    bbox: Some(BBox::new(240, 100, 340, 140)),
                    ..Default::default()
                },
            ],
            bbox: Some(block.bbox),
            ..Default::default()
        }];

        let mut image = RgbImage::filled(400, 200, [255, 255, 255]);
        // 在中間畫黃色螢光條 + 黑色文字條紋
        for y in 100..140 {
            for x in 140..240 {
                image.set_pixel(x, y, [255, 240, 80]);
            }
        }
        draw_glyph_stripes(&mut image, BBox::new(65, 105, 335, 135), [20, 20, 20]);

        let layout = LayoutPage {
            size_pt: (400.0, 200.0),
            blocks: vec![block],
            ..Default::default()
        };
        let options = BuildOptions {
            background_resolution: BackgroundResolution::FullImage,
            ..Default::default()
        };
        let (deck, _) = build_deck(
            &[PageInput {
                layout: &layout,
                image: &image,
                scene: None,
            }],
            &options,
        )
        .unwrap();

        let xml =
            String::from_utf8(n2p_ooxml::xml::to_bytes(&deck.slide(0).unwrap()).unwrap()).unwrap();
        assert!(xml.contains("<a:highlight>"), "應輸出行內螢光標記");

        let media = deck
            .package()
            .part_names()
            .find(|p| p.starts_with("ppt/media/"))
            .unwrap()
            .to_owned();
        let bg = RgbImage::from_png_bytes(deck.package().part(&media).unwrap()).unwrap();
        let p = bg.pixel(190, 120);
        assert!(p[2] > 220, "黃色螢光條應被從背景抹除回白色，實際 {p:?}");
    }

    #[test]
    fn custom_inpaint_hook_runs_for_textured_background() {
        let mut block = Block::new(BlockKind::Text, BBox::new(80, 60, 320, 120));
        block.text = "紋理背景文字".into();
        block.lines = vec![Line {
            spans: vec![Span::text_only(block.text.clone())],
            bbox: Some(block.bbox),
            ..Default::default()
        }];
        let layout = LayoutPage {
            size_pt: (400.0, 200.0),
            blocks: vec![block],
            ..Default::default()
        };
        // 多色階雜訊紋理背景（mad >= 8.0）+ 深色筆畫
        let mut image = RgbImage::filled(400, 200, [140, 140, 140]);
        for y in 0..200u32 {
            for x in 0..400u32 {
                let v = (80 + ((x * 17 + y * 31) % 120)) as u8;
                image.set_pixel(x, y, [v, v, v]);
            }
        }
        draw_glyph_stripes(&mut image, BBox::new(85, 65, 315, 115), [10, 10, 10]);

        let mut called = 0usize;
        let mut hook = |_img: &mut RgbImage, mask: &Mask| -> Result<()> {
            assert!(!mask.is_empty());
            called += 1;
            Ok(())
        };
        let options = BuildOptions {
            background_resolution: BackgroundResolution::FullImage,
            ..Default::default()
        };
        build_deck_with_hooks(
            &[PageInput {
                layout: &layout,
                image: &image,
                scene: None,
            }],
            &options,
            &mut |_| true,
            Some(&mut hook),
        )
        .unwrap();
        assert_eq!(called, 1, "複雜紋理頁面應整頁呼叫一次自訂修補回呼");
    }
}
