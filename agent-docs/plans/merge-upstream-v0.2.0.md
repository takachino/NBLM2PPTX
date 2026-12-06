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
2. [ ] `upstream/main` をマージし、15 ファイル 75 か所の衝突を解消する
   - 方針: こちらの機能 (言語選択、日本語/簡体字フォント、配置制約、傾き保持、信頼度保持) と upstream の機能 (リッチテキスト、縦書き、図形、表、Windows) を両立させる
3. [ ] cloud feature の既定を外し、README とパッケージスクリプトの説明を合わせる
4. [ ] `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets`、`cargo test --workspace`、`--features cloud` でのビルドを通す
5. [ ] `xtask compat` と `visual-diff` で PPTX 出力を確認する
6. [ ] PR を作りレビューを受ける

## 留意点

- upstream は `textmask.rs` を大きく書き換えた。Issue #10 (文字消去の滲み) の計画書 `erasure-smudge-root-cause.md` は、取り込み後に前提を見直す。
- upstream の変更は 1 コミットに集約されているため、機能ごとの cherry-pick はしない。

## 進捗記録
