//! 雲端模式（Nano Banana 3 拆圖層）的介面文字，六種語言。
//!
//! 進度與報告用的文字在沒有 `cloud` feature 的建置也會編譯（進度列共用），所以這個檔案不加 cfg。
//! 同意畫面的繁中原文要與 PRIVACY.md 一致；改內容時要換 `n2p_cloud::CONSENT_MARKER` 的版本。
//! 不放任何價格或花費的說明（見 `tests/no_cost_text.rs`）。

// 進度・報告用の一部は cloud 無しの建置では使われない
#![cfg_attr(not(feature = "cloud"), allow(dead_code))]

use crate::i18n::Language;

/// 雲端模式的靜態文字。
#[cfg_attr(not(feature = "cloud"), allow(dead_code))]
pub struct CloudStrings {
    /// 同意畫面的條目（規格 §6.2）。
    pub consent_lines: [&'static str; 5],
    pub consent_title: &'static str,
    pub consent_intro: &'static str,
    pub consent_agree: &'static str,
    pub back: &'static str,
    pub confirm_start: &'static str,
    pub section_title: &'static str,
    pub enable_checkbox: &'static str,
    pub key_hint: &'static str,
    pub key_saved: &'static str,
    pub delete_key: &'static str,
    pub detail_label: &'static str,
    pub detail_standard: &'static str,
    pub detail_fine: &'static str,
    pub objects_only_note: &'static str,
    pub billing_note: &'static str,
    pub clear_cache: &'static str,
    pub report_heading: &'static str,
    pub keep_awake_note: &'static str,
    pub close_dialog_first: &'static str,
    pub cache_folder_missing: &'static str,
    pub settings_folder_missing: &'static str,
    pub needs_consent: &'static str,
    pub needs_key: &'static str,
    pub layers_wait: &'static str,
    pub layers_uploading: &'static str,
    pub layers_google_processing: &'static str,
    pub layers_done: &'static str,
    pub layers_fallback: &'static str,
    pub standard_disclosure: &'static str,
    pub no_pages_used: &'static str,
}

impl Language {
    pub fn cloud(self) -> &'static CloudStrings {
        match self {
            Language::ZhTw => &ZH_TW,
            Language::ZhCn => &ZH_CN,
            Language::En => &EN,
            Language::Ja => &JA,
            Language::Es => &ES,
            Language::Fr => &FR,
        }
    }

    /// 項目の区切り（CJK は「、」、その他は「, 」）。
    pub fn list_separator(self) -> &'static str {
        match self {
            Language::ZhTw | Language::ZhCn | Language::Ja => "、",
            Language::En | Language::Es | Language::Fr => ", ",
        }
    }

    pub fn stage_layers(self, summary: &str) -> String {
        match self {
            Language::ZhTw => format!("雲端拆圖層：{summary}"),
            Language::ZhCn => format!("云端拆图层：{summary}"),
            Language::En => format!("Cloud layering: {summary}"),
            Language::Ja => format!("クラウドでレイヤー分解：{summary}"),
            Language::Es => format!("Capas en la nube: {summary}"),
            Language::Fr => format!("Calques dans le cloud : {summary}"),
        }
    }

    pub fn stage_assemble(self, page: usize, total: usize) -> String {
        match self {
            Language::ZhTw => format!("組裝投影片 {page}/{total}"),
            Language::ZhCn => format!("组装幻灯片 {page}/{total}"),
            Language::En => format!("Assembling slide {page}/{total}"),
            Language::Ja => format!("スライドを組み立て中 {page}/{total}"),
            Language::Es => format!("Montando diapositiva {page}/{total}"),
            Language::Fr => format!("Assemblage de la diapositive {page}/{total}"),
        }
    }

    pub fn layers_summary(
        self,
        done: usize,
        active: usize,
        fallback: usize,
        total: usize,
    ) -> String {
        match self {
            Language::ZhTw => {
                format!("完成 {done}、處理中 {active}、退回本機 {fallback}，共 {total} 頁")
            }
            Language::ZhCn => {
                format!("完成 {done}、处理中 {active}、退回本机 {fallback}，共 {total} 页")
            }
            Language::En => format!(
                "{done} done, {active} in progress, {fallback} fell back to local, {total} pages"
            ),
            Language::Ja => format!(
                "完了 {done}、処理中 {active}、ローカルへ切り替え {fallback}、全 {total} ページ"
            ),
            Language::Es => format!(
                "{done} listas, {active} en curso, {fallback} pasaron al proceso local, {total} páginas"
            ),
            Language::Fr => format!(
                "{done} terminées, {active} en cours, {fallback} repassées en local, {total} pages"
            ),
        }
    }

    pub fn layers_page_line(self, page: usize, state: &str) -> String {
        match self {
            Language::ZhTw => format!("第 {page} 頁：{state}"),
            Language::ZhCn => format!("第 {page} 页：{state}"),
            Language::En => format!("Page {page}: {state}"),
            Language::Ja => format!("{page} ページ目：{state}"),
            Language::Es => format!("Página {page}: {state}"),
            Language::Fr => format!("Page {page} : {state}"),
        }
    }

    pub fn report_pages(self, pages: &str) -> String {
        match self {
            Language::ZhTw => format!("NB3 頁：{pages}"),
            Language::ZhCn => format!("NB3 页：{pages}"),
            Language::En => format!("NB3 pages: {pages}"),
            Language::Ja => format!("NB3 のページ：{pages}"),
            Language::Es => format!("Páginas con NB3: {pages}"),
            Language::Fr => format!("Pages NB3 : {pages}"),
        }
    }

    pub fn report_fallback(self, page: usize, reason: &str) -> String {
        match self {
            Language::ZhTw => format!("退回本機 p{page}：{reason}"),
            Language::ZhCn => format!("退回本机 p{page}：{reason}"),
            Language::En => format!("Fell back to local, p{page}: {reason}"),
            Language::Ja => format!("ローカルへ切り替え p{page}：{reason}"),
            Language::Es => format!("Proceso local, p{page}: {reason}"),
            Language::Fr => format!("Repassée en local, p{page} : {reason}"),
        }
    }

    pub fn page_count_failed(self, file: &str, error: &str) -> String {
        match self {
            Language::ZhTw => format!("無法讀取 {file} 的頁數：{error}"),
            Language::ZhCn => format!("无法读取 {file} 的页数：{error}"),
            Language::En => format!("Could not read the page count of {file}: {error}"),
            Language::Ja => format!("{file} のページ数を読み取れません：{error}"),
            Language::Es => format!("No se pudo leer el número de páginas de {file}: {error}"),
            Language::Fr => format!("Impossible de lire le nombre de pages de {file} : {error}"),
        }
    }

    pub fn confirm_send(self, pages: usize, minutes_low: u32, minutes_high: u32) -> String {
        match self {
            Language::ZhTw => {
                format!("將送出 {pages} 頁到 Google Gemini，約 {minutes_low}–{minutes_high} 分鐘。")
            }
            Language::ZhCn => {
                format!("将发送 {pages} 页到 Google Gemini，约 {minutes_low}–{minutes_high} 分钟。")
            }
            Language::En => format!(
                "{pages} pages will be sent to Google Gemini; this takes about {minutes_low}–{minutes_high} minutes."
            ),
            Language::Ja => format!(
                "{pages} ページを Google Gemini に送信します。所要時間は約 {minutes_low}～{minutes_high} 分です。"
            ),
            Language::Es => format!(
                "Se enviarán {pages} páginas a Google Gemini; tardará unos {minutes_low}–{minutes_high} minutos."
            ),
            Language::Fr => format!(
                "{pages} pages seront envoyées à Google Gemini ; cela prend environ {minutes_low}–{minutes_high} minutes."
            ),
        }
    }

    pub fn delete_key_failed(self, error: &str) -> String {
        match self {
            Language::ZhTw => format!("刪除金鑰失敗：{error}"),
            Language::ZhCn => format!("删除密钥失败：{error}"),
            Language::En => format!("Could not delete the key: {error}"),
            Language::Ja => format!("キーを削除できませんでした：{error}"),
            Language::Es => format!("No se pudo eliminar la clave: {error}"),
            Language::Fr => format!("Impossible de supprimer la clé : {error}"),
        }
    }

    pub fn save_key_failed(self, error: &str) -> String {
        match self {
            Language::ZhTw => format!("儲存金鑰失敗：{error}"),
            Language::ZhCn => format!("保存密钥失败：{error}"),
            Language::En => format!("Could not save the key: {error}"),
            Language::Ja => format!("キーを保存できませんでした：{error}"),
            Language::Es => format!("No se pudo guardar la clave: {error}"),
            Language::Fr => format!("Impossible d’enregistrer la clé : {error}"),
        }
    }

    pub fn consent_save_failed(self, error: &str) -> String {
        match self {
            Language::ZhTw => format!("無法記錄同意：{error}"),
            Language::ZhCn => format!("无法记录同意：{error}"),
            Language::En => format!("Could not record your consent: {error}"),
            Language::Ja => format!("同意を記録できませんでした：{error}"),
            Language::Es => format!("No se pudo registrar el consentimiento: {error}"),
            Language::Fr => format!("Impossible d’enregistrer le consentement : {error}"),
        }
    }

    pub fn consent_delete_failed(self, error: &str) -> String {
        match self {
            Language::ZhTw => format!("無法刪除同意紀錄：{error}"),
            Language::ZhCn => format!("无法删除同意记录：{error}"),
            Language::En => format!("Could not delete the consent record: {error}"),
            Language::Ja => format!("同意の記録を削除できませんでした：{error}"),
            Language::Es => format!("No se pudo eliminar el registro de consentimiento: {error}"),
            Language::Fr => {
                format!("Impossible de supprimer l’enregistrement du consentement : {error}")
            }
        }
    }

    pub fn cache_cleared(self, count: usize) -> String {
        match self {
            Language::ZhTw => format!("已清除 {count} 個雲端快取項目。"),
            Language::ZhCn => format!("已清除 {count} 个云端缓存项目。"),
            Language::En => format!("Cleared {count} cloud cache items."),
            Language::Ja => format!("クラウドのキャッシュを {count} 件消去しました。"),
            Language::Es => format!("Se borraron {count} elementos de la caché en la nube."),
            Language::Fr => format!("{count} éléments du cache cloud supprimés."),
        }
    }

    pub fn cache_clear_failed(self, error: &str) -> String {
        match self {
            Language::ZhTw => format!("清除雲端快取失敗：{error}"),
            Language::ZhCn => format!("清除云端缓存失败：{error}"),
            Language::En => format!("Could not clear the cloud cache: {error}"),
            Language::Ja => format!("クラウドのキャッシュを消去できませんでした：{error}"),
            Language::Es => format!("No se pudo borrar la caché en la nube: {error}"),
            Language::Fr => format!("Impossible de vider le cache cloud : {error}"),
        }
    }
}

const ZH_TW: CloudStrings = CloudStrings {
    consent_lines: [
        "送出什麼：所選 PDF 每一頁的畫面影像，以及拆解指令。",
        "送給誰：Google Gemini API（generativelanguage.googleapis.com），使用你自己的 API Key，\
         依你與 Google 之間的條款處理。",
        "開發者不會收到這些資料；本 App 沒有自己的伺服器。",
        "頁面影像與回傳的圖層暫存在本機；超過 7 天的項目會在下次開啟 App 時自動刪除，\
         也可在「進階設定」按「清除雲端快取」立即刪除。",
        "撤回：取消勾選即停止傳送；「刪除金鑰」會從本機移除金鑰。",
    ],
    consent_title: "雲端模式：資料傳送說明",
    consent_intro: "啟用前請確認以下內容：",
    consent_agree: "同意並啟用",
    back: "返回",
    confirm_start: "開始轉換",
    section_title: "雲端模式（選配，自備 Google Gemini API Key）",
    enable_checkbox: "用 Nano Banana 3 拆解圖層",
    key_hint: "貼上 Google AI Studio 的 API Key",
    key_saved: "已儲存 Gemini API Key",
    delete_key: "刪除金鑰",
    detail_label: "拆解細度",
    detail_standard: "標準",
    detail_fine: "精細",
    objects_only_note: "雲端模式只套用在物件版；目前的輸出版本不會送出任何頁面。",
    billing_note: "⚠ 需要已開通計費的 Google 帳號。",
    clear_cache: "清除雲端快取",
    report_heading: "雲端拆圖層報告",
    keep_awake_note: "轉換中請勿闔上螢幕：闔上會讓電腦睡眠，中斷雲端處理。",
    close_dialog_first: "請先關閉對話框再加入檔案。",
    cache_folder_missing: "找不到雲端快取資料夾。",
    settings_folder_missing: "找不到設定資料夾",
    needs_consent: "請先閱讀並同意雲端模式的資料傳送說明。",
    needs_key: "請輸入 Gemini API Key。",
    layers_wait: "等待",
    layers_uploading: "上傳中",
    layers_google_processing: "Google 處理中",
    layers_done: "完成",
    layers_fallback: "已退回本機流程",
    standard_disclosure: "標準模式對分格漫畫拆得較粗：格內人物可能留在整格圖裡。",
    no_pages_used: "沒有頁面使用 NB3",
};

const ZH_CN: CloudStrings = CloudStrings {
    consent_lines: [
        "发送内容：所选 PDF 每一页的页面图像，以及拆解指令。",
        "发送对象：Google Gemini API（generativelanguage.googleapis.com），使用你自己的 API Key，\
         按你与 Google 之间的条款处理。",
        "开发者不会收到这些数据；本 App 没有自己的服务器。",
        "页面图像与返回的图层暂存在本机；超过 7 天的项目会在下次打开 App 时自动删除，\
         也可在“高级设置”中点击“清除云端缓存”立即删除。",
        "撤回：取消勾选即停止发送；“删除密钥”会从本机移除密钥。",
    ],
    consent_title: "云端模式：数据发送说明",
    consent_intro: "启用前请确认以下内容：",
    consent_agree: "同意并启用",
    back: "返回",
    confirm_start: "开始转换",
    section_title: "云端模式（可选，自备 Google Gemini API Key）",
    enable_checkbox: "用 Nano Banana 3 拆解图层",
    key_hint: "粘贴 Google AI Studio 的 API Key",
    key_saved: "已保存 Gemini API Key",
    delete_key: "删除密钥",
    detail_label: "拆解粒度",
    detail_standard: "标准",
    detail_fine: "精细",
    objects_only_note: "云端模式只用于对象版；当前的输出版本不会发送任何页面。",
    billing_note: "⚠ 需要已开通计费的 Google 账号。",
    clear_cache: "清除云端缓存",
    report_heading: "云端拆图层报告",
    keep_awake_note: "转换期间请勿合上屏幕：合上会使电脑睡眠，中断云端处理。",
    close_dialog_first: "请先关闭对话框再添加文件。",
    cache_folder_missing: "找不到云端缓存文件夹。",
    settings_folder_missing: "找不到设置文件夹",
    needs_consent: "请先阅读并同意云端模式的数据发送说明。",
    needs_key: "请输入 Gemini API Key。",
    layers_wait: "等待",
    layers_uploading: "上传中",
    layers_google_processing: "Google 处理中",
    layers_done: "完成",
    layers_fallback: "已退回本机流程",
    standard_disclosure: "标准模式对分格漫画拆得较粗：格内人物可能留在整格图里。",
    no_pages_used: "没有页面使用 NB3",
};

const EN: CloudStrings = CloudStrings {
    consent_lines: [
        "What is sent: an image of every page of the selected PDFs, plus the layering instructions.",
        "Sent to: the Google Gemini API (generativelanguage.googleapis.com), using your own API key, \
         under the terms between you and Google.",
        "The developer does not receive this data; this app has no servers of its own.",
        "Page images and the returned layers are cached locally. Items older than 7 days are deleted \
         automatically the next time you open the app, or immediately with “Clear cloud cache” in \
         Advanced Settings.",
        "Withdraw: unchecking the option stops sending; “Delete key” removes the saved key from this device.",
    ],
    consent_title: "Cloud mode: what is sent",
    consent_intro: "Please confirm the following before enabling:",
    consent_agree: "Agree and enable",
    back: "Back",
    confirm_start: "Start Conversion",
    section_title: "Cloud mode (optional, bring your own Google Gemini API key)",
    enable_checkbox: "Split pages into layers with Nano Banana 3",
    key_hint: "Paste your Google AI Studio API key",
    key_saved: "Gemini API key saved",
    delete_key: "Delete key",
    detail_label: "Detail",
    detail_standard: "Standard",
    detail_fine: "Fine",
    objects_only_note: "Cloud mode only applies to the Objects version; the current output version sends no pages.",
    billing_note: "⚠ Requires a Google account with billing enabled.",
    clear_cache: "Clear cloud cache",
    report_heading: "Cloud layering report",
    keep_awake_note: "Do not close the lid while converting: the computer would sleep and interrupt the cloud processing.",
    close_dialog_first: "Close the dialog before adding files.",
    cache_folder_missing: "Cannot find the cloud cache folder.",
    settings_folder_missing: "Cannot find the settings folder",
    needs_consent: "Read and agree to the cloud mode data notice first.",
    needs_key: "Enter a Gemini API key.",
    layers_wait: "Waiting",
    layers_uploading: "Uploading",
    layers_google_processing: "Processing at Google",
    layers_done: "Done",
    layers_fallback: "Fell back to local processing",
    standard_disclosure: "Standard detail splits comic panels coarsely: characters inside a panel may stay in the panel image.",
    no_pages_used: "No page used NB3",
};

const JA: CloudStrings = CloudStrings {
    consent_lines: [
        "送信する内容：選択した PDF の各ページの画像と、レイヤー分解の指示。",
        "送信先：Google Gemini API（generativelanguage.googleapis.com）。ご自身の API キーを使い、\
         ご自身と Google との間の規約に従って処理されます。",
        "開発者がこれらのデータを受け取ることはありません。このアプリには独自のサーバーがありません。",
        "ページ画像と返されたレイヤーはローカルに一時保存されます。7 日を超えた項目は、次にアプリを\
         開いたときに自動で削除されます。「詳細設定」の「クラウドのキャッシュを消去」で今すぐ削除することもできます。",
        "撤回：チェックを外すと送信を停止します。「キーを削除」を押すと、保存したキーがこの端末から削除されます。",
    ],
    consent_title: "クラウドモード：送信するデータについて",
    consent_intro: "有効にする前に、次の内容をご確認ください。",
    consent_agree: "同意して有効にする",
    back: "戻る",
    confirm_start: "変換開始",
    section_title: "クラウドモード（任意、ご自身の Google Gemini API キーを使用）",
    enable_checkbox: "Nano Banana 3 でレイヤーに分解する",
    key_hint: "Google AI Studio の API キーを貼り付け",
    key_saved: "Gemini API キーを保存済み",
    delete_key: "キーを削除",
    detail_label: "分解の細かさ",
    detail_standard: "標準",
    detail_fine: "細かい",
    objects_only_note: "クラウドモードはオブジェクト版にだけ適用されます。現在の出力版ではページを送信しません。",
    billing_note: "⚠ 課金を有効にした Google アカウントが必要です。",
    clear_cache: "クラウドのキャッシュを消去",
    report_heading: "クラウドのレイヤー分解レポート",
    keep_awake_note: "変換中は画面を閉じないでください。スリープするとクラウド処理が中断されます。",
    close_dialog_first: "ファイルを追加する前にダイアログを閉じてください。",
    cache_folder_missing: "クラウドのキャッシュフォルダが見つかりません。",
    settings_folder_missing: "設定フォルダが見つかりません",
    needs_consent: "先にクラウドモードのデータ送信に関する説明を読み、同意してください。",
    needs_key: "Gemini API キーを入力してください。",
    layers_wait: "待機中",
    layers_uploading: "アップロード中",
    layers_google_processing: "Google で処理中",
    layers_done: "完了",
    layers_fallback: "ローカル処理に切り替え済み",
    standard_disclosure: "標準の細かさでは、コマ割りの漫画を粗く分解します。コマ内の人物がコマの画像に残ることがあります。",
    no_pages_used: "NB3 を使ったページはありません",
};

const ES: CloudStrings = CloudStrings {
    consent_lines: [
        "Qué se envía: una imagen de cada página de los PDF seleccionados y las instrucciones de separación en capas.",
        "A quién: a la API de Google Gemini (generativelanguage.googleapis.com), con tu propia clave de API \
         y bajo las condiciones entre tú y Google.",
        "El desarrollador no recibe estos datos; esta app no tiene servidores propios.",
        "Las imágenes de página y las capas devueltas se guardan temporalmente en el equipo. Los elementos \
         con más de 7 días se eliminan automáticamente la próxima vez que abras la app, o al instante \
         con «Borrar caché en la nube» en Ajustes avanzados.",
        "Retirar el consentimiento: al desmarcar la opción se detiene el envío; «Eliminar clave» borra la clave guardada del equipo.",
    ],
    consent_title: "Modo en la nube: qué se envía",
    consent_intro: "Confirma lo siguiente antes de activarlo:",
    consent_agree: "Aceptar y activar",
    back: "Volver",
    confirm_start: "Iniciar conversión",
    section_title: "Modo en la nube (opcional, con tu propia clave de API de Google Gemini)",
    enable_checkbox: "Separar en capas con Nano Banana 3",
    key_hint: "Pega tu clave de API de Google AI Studio",
    key_saved: "Clave de API de Gemini guardada",
    delete_key: "Eliminar clave",
    detail_label: "Nivel de detalle",
    detail_standard: "Estándar",
    detail_fine: "Fino",
    objects_only_note: "El modo en la nube solo se aplica a la versión con objetos; la versión de salida actual no envía ninguna página.",
    billing_note: "⚠ Requiere una cuenta de Google con facturación activada.",
    clear_cache: "Borrar caché en la nube",
    report_heading: "Informe de capas en la nube",
    keep_awake_note: "No cierres la tapa durante la conversión: el equipo se suspendería y se interrumpiría el proceso en la nube.",
    close_dialog_first: "Cierra el cuadro de diálogo antes de añadir archivos.",
    cache_folder_missing: "No se encuentra la carpeta de la caché en la nube.",
    settings_folder_missing: "No se encuentra la carpeta de ajustes",
    needs_consent: "Lee y acepta primero el aviso sobre los datos del modo en la nube.",
    needs_key: "Introduce una clave de API de Gemini.",
    layers_wait: "En espera",
    layers_uploading: "Subiendo",
    layers_google_processing: "Procesando en Google",
    layers_done: "Listo",
    layers_fallback: "Pasó al proceso local",
    standard_disclosure: "El nivel estándar separa de forma gruesa las viñetas de cómic: los personajes dentro de una viñeta pueden quedar en la imagen de la viñeta.",
    no_pages_used: "Ninguna página usó NB3",
};

const FR: CloudStrings = CloudStrings {
    consent_lines: [
        "Ce qui est envoyé : une image de chaque page des PDF sélectionnés, ainsi que les instructions de séparation en calques.",
        "Destinataire : l’API Google Gemini (generativelanguage.googleapis.com), avec votre propre clé d’API \
         et selon les conditions qui vous lient à Google.",
        "Le développeur ne reçoit pas ces données ; cette application n’a pas de serveur propre.",
        "Les images de page et les calques renvoyés sont conservés en local. Les éléments de plus de 7 jours \
         sont supprimés automatiquement à la prochaine ouverture de l’application, ou immédiatement via \
         « Vider le cache cloud » dans les paramètres avancés.",
        "Retrait : décocher l’option arrête l’envoi ; « Supprimer la clé » supprime la clé enregistrée de cet appareil.",
    ],
    consent_title: "Mode cloud : ce qui est envoyé",
    consent_intro: "Veuillez confirmer ce qui suit avant de l’activer :",
    consent_agree: "Accepter et activer",
    back: "Retour",
    confirm_start: "Démarrer la conversion",
    section_title: "Mode cloud (facultatif, avec votre propre clé d’API Google Gemini)",
    enable_checkbox: "Séparer en calques avec Nano Banana 3",
    key_hint: "Collez votre clé d’API Google AI Studio",
    key_saved: "Clé d’API Gemini enregistrée",
    delete_key: "Supprimer la clé",
    detail_label: "Niveau de détail",
    detail_standard: "Standard",
    detail_fine: "Fin",
    objects_only_note: "Le mode cloud ne s’applique qu’à la version avec objets ; la version de sortie actuelle n’envoie aucune page.",
    billing_note: "⚠ Nécessite un compte Google avec facturation activée.",
    clear_cache: "Vider le cache cloud",
    report_heading: "Rapport de séparation en calques (cloud)",
    keep_awake_note: "Ne fermez pas l’écran pendant la conversion : l’ordinateur se mettrait en veille et interromprait le traitement cloud.",
    close_dialog_first: "Fermez la boîte de dialogue avant d’ajouter des fichiers.",
    cache_folder_missing: "Dossier du cache cloud introuvable.",
    settings_folder_missing: "Dossier des réglages introuvable",
    needs_consent: "Lisez et acceptez d’abord l’information sur les données du mode cloud.",
    needs_key: "Saisissez une clé d’API Gemini.",
    layers_wait: "En attente",
    layers_uploading: "Envoi en cours",
    layers_google_processing: "Traitement chez Google",
    layers_done: "Terminé",
    layers_fallback: "Repassée en traitement local",
    standard_disclosure: "Le niveau standard sépare grossièrement les cases de bande dessinée : les personnages d’une case peuvent rester dans l’image de la case.",
    no_pages_used: "Aucune page n’a utilisé NB3",
};
