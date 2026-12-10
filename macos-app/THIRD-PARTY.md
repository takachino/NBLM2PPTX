# 第三方來源與授權

NBLM2PPTX for macOS（本目錄）採 MIT 授權（見 repo 根目錄 `LICENSE`）。以下內容來自第三方。

## NotebookLM2PPT

- 來源：<https://github.com/elliottzheng/NotebookLM2PPT>
- 授權：MIT，Copyright (c) 2026 Elliott Zheng（全文附於下方）
- 下列模組移植自它的 Python 實作，原始檔名寫在各檔的模組註解：
  `n2p-image`（`diversity`、`inpaint`、`transform`、`watermark`）、`n2p-pdf`、`n2p-mineru`、
  `n2p-build` 的部分版面邏輯。
- `fixtures/floyd.pdf`：上游 `examples/floyd.pdf`，用於點陣化幾何與管線測試。
- `fixtures/image-fixtures/`：用上游的 Python 實作算出的參考輸出（產生方式見
  `fixtures/make_image_fixtures.py`）。

## winit（vendored）

- 來源：<https://github.com/rust-windowing/winit> 0.30.13，授權 Apache-2.0（`vendor/winit/LICENSE`）
- `vendor/winit` 是它的修改版，經 `Cargo.toml` 的 `[patch.crates-io]` 取代 crates.io 版本。
  唯一的修改：移除私有 API `CGSSetWindowBackgroundBlurRadius` 的宣告與呼叫（Mac App Store 審核會拒絕），
  修改處以 `n2p:` 註解標示（`src/platform_impl/macos/ffi.rs`、`window_delegate.rs`）。

## 字形の比較に使用するライブラリ

- `ab_glyph` 0.2.32: <https://github.com/alexheretic/ab-glyph>、Apache-2.0 または MIT。
- インストール済みフォントの字形をローカルで描画し、原稿の筆画と比較するために使用する。
  OS やアプリに付属するフォントファイルは読み取りのみで、ソースや生成 PPTX へ埋め込まない。

## クラウドモード用ライブラリ

- `security-framework` 3.7: <https://github.com/kornelski/rust-security-framework>、Apache-2.0 または MIT。
- 任意のクラウドモード(`cloud` feature)で、Gemini API キーを macOS のキーチェーンへ保存するために使用する。

## 比較資料を作る開発用ライブラリ

- Pillow 13.0.0: [公式サイトのライセンス説明](https://pillow.readthedocs.io/en/stable/about.html#license)、MIT-CMU。
- `scripts/full_page_review.py` と `scripts/quality_eval_example.py` が、PNG の拡縮、結合、ラベルの描画に使用する。
  PEP 723 で版を固定し、`uv run` の隔離環境へ解決する。アプリには同梱しない。
- 比較に使用するインストール済みフォントは読み取りのみで、フォントファイルの原本は同梱しない。
  LibreOffice の描画用 PDF に埋め込まれるサブセットは、実資料と一緒にローカル保存する。

## upstream v0.2.0 で追加された依存

- `vtracer` 0.6: <https://github.com/visioncortex/vtracer>、MIT または Apache-2.0。
  切り出した平坦な図標を SVG に変換するために使用する。
- `windows` 0.58: <https://github.com/microsoft/windows-rs>、MIT または Apache-2.0。
  Windows 版で `Windows.Media.Ocr` を呼ぶためにのみ使用する。
- `DirectML.dll`: `scripts/package-windows.sh` が `ort` の配布物に含まれる場合だけ Windows 版へ同梱する。
  Microsoft の DirectML ライセンスに従う。macOS 版には含まれない。

## 執行期下載的模型（不隨原始碼或 app 散布）

| 模型 | 下載來源 | 授權 |
| :--- | :--- | :--- |
| LaMa（`lama_fp32.onnx`） | <https://huggingface.co/Carve/LaMa-ONNX> | Apache-2.0 |
| MobileSAM encoder／decoder | <https://huggingface.co/Acly/MobileSAM> | ONNX 匯出為 MIT；原始 MobileSAM 為 Apache-2.0 |

模型在第一次使用時下載到 `~/Library/Caches/n2p/`。LaMa 的 GPU 版
（`lama_fp32.coreml-v1.onnx`）是在使用者機器上由原模型改寫而成，同樣不散布。

## ONNX protobuf 定義

- `crates/n2p-image/proto/onnx.proto`：ONNX 官方定義，Apache-2.0（檔頭有 SPDX 標示）。
- `crates/n2p-image/src/onnx_pb/onnx.rs`：由上述檔案以 rust-protobuf 3.7.2 產生。

## 附錄：NotebookLM2PPT 授權全文

```text
MIT License

Copyright (c) 2026 Elliott Zheng

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
