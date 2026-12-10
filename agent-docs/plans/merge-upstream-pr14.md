# upstream PR #14 (v0.3.0 NB3 圖層モード) までの取り込み

## 目的

`laihenyi/NBLM2PPTX` の `main` を PR #14 のマージコミット (`79e1082`) まで取り込む。
前回 (`merge-upstream-v0.2.0.md`) は v0.2.0 (`9665230`) までだった。
こちらのフォークと方針が大きく異ならない部分だけを入れる。

## 前提 (2026-12-10 ユーザー依頼)

- PR #8 (`.DS_Store` を無視) は upstream にマージ済み。影響なし。
- cloud (Gemini) は「既定」ではなく「オプション」として取り込み済み。既定はローカル実行。

## 取り込み範囲

`9665230..79e1082` の 約 70 コミット、91 ファイル。

- NB3 圖層モード: 新 crate `n2p-svgscene` (SVG → Scene)、`n2p-cloud` の layers / keystore / consent、`n2p-build` の NB3 組み立て、`n2p-ooxml` の VectorShape と影、`--cloud-layers` (CLI)、GUI のクラウド設定・同意画面・費用確認
- 鍵の保存: macOS はキーチェーン、他 OS は `0o600` のファイル (Windows でも動くので OS 専用技術ではない)
- CI (`.github/workflows/rust.yml`)、PRIVACY.md、README 類、設計文書 (`docs/superpowers/`)
- 版数 0.3.0、App Store build 4

## 方針の判断

| 項目 | 判断 | 理由 |
| --- | --- | --- |
| cloud の既定 | `default = []` を維持 (upstream は `["cloud"]` に戻している) | 既定はローカル実行、というユーザー決定 |
| NB3 モード自体 | 取り込む | 既定オフ、BYOK、同意画面つき。オプションの cloud と矛盾しない |
| App Store 版にクラウドを組み込む変更 | 見送る (調査後に確定) | 配布物のネットワーク機能と審査上の説明が変わる。ユーザーの決定事項ではない |
| 実行時メッセージ | 英語に揃える (#6 の方針) | 既存の CLI メッセージ規約 |
| GUI 文言 | i18n の 6 言語へ移す | 前回と同じ |

## 手順

1. [x] ブランチ `chore/merge-upstream-v0.3.0-nb3` を作る
2. [x] #12 が squash マージで upstream との祖先関係を失っていたため、`9665230` を `-s ours` で記録して共通祖先を戻す (衝突 42 → 16 ファイル)
3. [x] `79e1082` をマージし、16 ファイルの衝突を解消する
4. [x] `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets`、`cargo test --workspace`、`--features cloud` でのビルドを通す
5. [x] `xtask compat` と `visual-diff` で PPTX 出力を確認する
6. [x] 実資料でマージ前後の変換結果を比べる (cloud なしの既定動作が変わっていないこと)
7. [x] THIRD-PARTY.md に新しい依存を追記する
8. [x] PR を作る。マージは squash ではなくマージコミットで行うよう依頼する (祖先関係を保つため)

## 進捗記録

### 2026-12-10 GUI 以外の統合結果

- `n2p-build`:
  - NB3 は `lama_guard` / `erase_text_regions` / `build_text_box_and_erase` / `EraseRegion` / `TextEnv` / `build_page` に依存する。こちらは消去処理が別設計なので、upstream の切り出しをそのまま使わず、こちらのロジックから同名の関数を切り出して NB3 に渡した。
  - `erase_text_regions` = 表・カードの枠消去 → 文字消去 (`text_inpaint`) → クラウド修補フック → 保護画素の復元。保護マスクは引数で受け取る (NB3 の頁は空)。
  - `block_erase_regions` で「行ごとの消去領域」を共通化し、`build_page` と `build_text_box_and_erase` が同じ処理を使う。
  - NB3 の文字枠の回転は、こちらの `TextBox::rotation_deg` に統一した (upstream の `rot_deg` は廃止)。
- `n2p-core`: upstream で `b64.rs` が `n2p-cloud` から移動した。メッセージは英語に直した。
- `n2p-cloud` の `Error::Keychain` を英語化して取り込んだ。
- feature: `default = []` を維持。`appstore = []` も維持 (upstream は `["cloud"]`)。
- CLI: `--cloud-layers` と `CloudLayersArg` は `cloud` feature のときだけ有効。`--nb3-svg-dir` (開発用、非表示) は常に有効。
- 実行時メッセージの英語化は、衝突部分と CLI のみ。新しい crate (`n2p-cloud` の layers/keystore/consent、`n2p-svgscene`、NB3 のログ) に残る中国語メッセージは別途扱う。
- 既知の限界 (マージ前から。今回の変更ではない): このフォークの筆画マスクは全域の輝度二値化なので、暗い物件の上の暗い文字は拾えない。upstream のテスト `object_above_text_takes_nb3_where_the_erase_reached_it` はこれを前提にしていたため、物件色を文字が拾える明るさに変えた。
- 検証 (GUI 以外、cloud 有効・無効の両方): `n2p-build` 124+4+19、`n2p-pipeline` 18、`n2p-cli` 9、他の crate もすべて通過。

### 2026-12-10 GUI 統合と検証の結果

- GUI: NB3 の UI を取り込み、中国語固定だった約 60 の文言を 6 言語化した (`n2p-gui/src/i18n_cloud.rs`)。
  同意画面の繁体字中国語は upstream と同一 (`CONSENT_MARKER` の版は変えない)。
  `JobProgress` / `LayersBoard` / `nb3_report_lines` / `cloud_blocker` / `convert_options` は `Language` を受け取る。
  旧クラウド UI 用の i18n キー 8 個 (`cloud_heading` ほか) は削除した。
- 新しい crate の中国語の実行時メッセージ (約 55 件) は英語にした (PR #6 の方針)。
- `appstore = []` を維持 (upstream は `["cloud"]`)。App Store 版にクラウドは入らない。
- CI (`rust.yml`) に、クラウド有効の clippy とテストの 2 手順を追加した。
- THIRD-PARTY.md に `security-framework` を追記した。
- 検証 (macOS arm64): `cargo fmt --check`、`clippy --workspace --all-targets -- -D warnings` (既定 / appstore / cloud)、
  `cargo test --workspace` (既定と cloud) がすべて成功。`xtask compat` (PowerPoint) と `visual-diff` (LibreOffice) も成功。
- 既定ビルドの出力: 実資料 (14 頁 PDF の 1-4 頁、標準版と `--extract-objects`) をマージ前 (`541c2b5`) と比較し、展開後の全ファイルが一致した。
- 未検証: Windows ビルド (対象ターゲット未導入)、実際の Gemini 要求 (API キーなし)、Keychain の実機動作。
