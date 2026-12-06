# upstream v0.2.0 の取り込み

## 目的

`laihenyi/NBLM2PPTX` の v0.2.0 (`0f395d5`) と、その後の `9665230` (`upstream/main`) を `feat/multilingual-ja` に取り込む。
こちら側の多言語対応、配置制約、品質改善 (分岐点 `4500bb7` 以降の 29 コミット) は維持する。

## 決定事項 (2026-12-07 ユーザー確認)

- Gemini を使う cloud 機能はオプションとして取り込む。既定のビルドと実行はローカルのみとする。
  - `n2p-cli` と `n2p-gui` の cargo feature `default` から `cloud` を外す。使う場合は `--features cloud` で明示する。
  - 実行時も、フラグ (`--cloud-refine` / `--cloud-inpaint`) や GUI のチェックを明示したときだけ送信する (upstream の挙動のまま)。
- Windows 対応は取り込む。Windows でもローカル OCR (`Windows.Media.Ocr`) と LaMa があるため、既定はローカル実行とする。

## 手順

1. [x] ブランチ `chore/merge-upstream-v0.2.0` を作り、計画書を置く
2. [x] `upstream/main` をマージし、15 ファイル 75 か所の衝突を解消する
   - 方針: こちらの機能 (言語選択、日本語/簡体字フォント、配置制約、傾き保持、信頼度保持) と upstream の機能 (リッチテキスト、縦書き、図形、表、Windows) を両立させる
3. [x] cloud feature の既定を外し、開発者向け README に有効化方法を書く
4. [x] `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets`、`cargo test --workspace`、`--features cloud` でのビルドを通す
5. [x] `xtask compat` と `visual-diff` で PPTX 出力を確認する
6. [ ] 実資料 (14 ページ) でマージ前後の変換結果を比べる
7. [ ] PR を作りレビューを受ける

## 留意点

- upstream は `textmask.rs` を大きく書き換えた。Issue #10 (文字消去の滲み) の計画書 `erasure-smudge-root-cause.md` は、取り込み後に前提を見直す。
- upstream の変更は 1 コミットに集約されているため、機能ごとの cherry-pick はしない。

## 進捗記録

### 2026-12-07 衝突解消の方針

- `n2p-build`: `build_page` は upstream の構成 (表 → カード → 独立文字框、SVG 物件、JPEG 背景、雲端修補フック) を土台にし、こちらの保護計画、配置制約、書体推定、行ごとの文字框、診断を載せた。
  - 表・カードに振り分ける対象は、保護計画で編集可能と判断した区塊に限る。保護した図形と重なるカードは作らない。
  - 文字の消去はこちらの方式 (全行をまとめたマスク、局所背景推定、保護画素の復元) を維持した。upstream の色付き膨張と `container_bg` は、表・カードの枠ごとの消去にだけ使う。蛍光ペンの帯は文字マスクに含めて同時に消す。
  - 雲端修補フックは、LaMa か筆画マスクで平坦でない背景のときだけ呼ぶ。
  - リッチ段落 (多色・箇条書き・ハイライト) と縦書きでは、行ごとの分割と書体推定を行わない。
- `n2p-vision`: グループ化は upstream の多段組み・縦書き対応を使い、各行に信頼度、元の OCR 枠、回転角を引き継ぐ。傾きが 8 度以上違う行は同じ段落にしない。診断はフィルター前の観測 (`raw_observations`) を記録する。
- `n2p-ooxml`: 名前が衝突したこちらの `TextRun` (太字の部分指定) を `EmphasisRun` に改名した。出力ではリッチ段落を優先する。
- GUI: upstream が追加した文言を 6 言語の i18n に移した。日本語の UI フォントに Windows の游ゴシックとメイリオを加えた。
- CLI: upstream の既定 DPI 225 を採用した。upstream 由来の実行時メッセージは英語に揃えた (#6 と同じ方針)。
- フォント: Windows の游ゴシック (`YuGothR.ttc` など) を日本語候補に加えた。
- 既知の制約: Windows ターゲットのビルドは、この macOS 環境にターゲットがないため未確認。
