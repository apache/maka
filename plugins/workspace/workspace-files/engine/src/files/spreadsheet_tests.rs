/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

use super::*;
use std::io::Write;
use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

fn open_test_dir(temp: &tempfile::TempDir) -> (PathBuf, Directory) {
    let root = dunce::canonicalize(temp.path()).unwrap();
    let workspace = root.join("ws");
    let private = root.join("private");
    let control = root.join("control");
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir_all(&private).unwrap();
    fs::create_dir_all(&control).unwrap();
    let (workspace, identity) = crate::directory::capture(&workspace).unwrap();
    let cancel = AtomicBool::new(false);
    let dir = Directory::open(
        &workspace, &identity, &private, &control, None, None, &cancel,
    )
    .unwrap();
    (workspace, dir)
}

fn default_opts() -> SpreadsheetReadOptions {
    SpreadsheetReadOptions {
        sheet: None,
        row_offset: 0,
        row_limit: DEFAULT_SPREADSHEET_PAGE_ROWS,
        expected_version: None,
    }
}

/// Build a valid OOXML (.xlsx) workbook in memory from (sheet_name, sheet_xml) pairs.
fn build_xlsx(sheets: &[(&str, &str)], shared_strings: &[&str]) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        let mut content_types = String::from(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>
  <Override PartName="/xl/sharedStrings.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml"/>"#,
        );
        for idx in 0..sheets.len() {
            content_types.push_str(&format!(
                r#"<Override PartName="/xl/worksheets/sheet{}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#,
                idx + 1
            ));
        }
        content_types.push_str("</Types>");
        zip.start_file("[Content_Types].xml", opts).unwrap();
        zip.write_all(content_types.as_bytes()).unwrap();

        zip.start_file("_rels/.rels", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
        )
        .unwrap();

        let mut wb_xml = String::from(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>"#,
        );
        let mut wb_rels = String::from(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdStyles" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rIdStrings" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/>"#,
        );
        for (idx, (name, _)) in sheets.iter().enumerate() {
            let n = idx + 1;
            wb_xml.push_str(&format!(
                r#"<sheet name="{name}" sheetId="{n}" r:id="rIdSheet{n}"/>"#
            ));
            wb_rels.push_str(&format!(
                r#"<Relationship Id="rIdSheet{n}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{n}.xml"/>"#
            ));
        }
        wb_xml.push_str("</sheets></workbook>");
        wb_rels.push_str("</Relationships>");

        zip.start_file("xl/workbook.xml", opts).unwrap();
        zip.write_all(wb_xml.as_bytes()).unwrap();
        zip.start_file("xl/_rels/workbook.xml.rels", opts).unwrap();
        zip.write_all(wb_rels.as_bytes()).unwrap();

        // Styles:
        // s="0": General
        // s="1": Date (numFmtId="14": mm-dd-yy)
        // s="2": DateTime (numFmtId="22": m/d/yy h:mm)
        // s="3": Time (numFmtId="21": h:mm:ss)
        zip.start_file("xl/styles.xml", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <cellXfs count="4">
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0"/>
    <xf numFmtId="14" fontId="0" fillId="0" borderId="0" applyNumberFormat="1"/>
    <xf numFmtId="22" fontId="0" fillId="0" borderId="0" applyNumberFormat="1"/>
    <xf numFmtId="21" fontId="0" fillId="0" borderId="0" applyNumberFormat="1"/>
  </cellXfs>
</styleSheet>"#,
        )
        .unwrap();

        let mut sst = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="{0}" uniqueCount="{0}">"#,
            shared_strings.len()
        );
        for s in shared_strings {
            sst.push_str(&format!("<si><t>{s}</t></si>"));
        }
        sst.push_str("</sst>");
        zip.start_file("xl/sharedStrings.xml", opts).unwrap();
        zip.write_all(sst.as_bytes()).unwrap();

        for (idx, (_, sheet_xml)) in sheets.iter().enumerate() {
            zip.start_file(format!("xl/worksheets/sheet{}.xml", idx + 1), opts)
                .unwrap();
            zip.write_all(sheet_xml.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }
    cursor.into_inner()
}

fn build_ods() -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut cursor);
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        zip.start_file("mimetype", stored).unwrap();
        zip.write_all(b"application/vnd.oasis.opendocument.spreadsheet")
            .unwrap();

        zip.start_file("META-INF/manifest.xml", deflated).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0">
  <manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.spreadsheet"/>
  <manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>
</manifest:manifest>"#,
        )
        .unwrap();

        zip.start_file("content.xml", deflated).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
  office:version="1.2">
  <office:body>
    <office:spreadsheet>
      <table:table table:name="Budget">
        <table:table-row>
          <table:table-cell office:value-type="string"><text:p>Item</text:p></table:table-cell>
          <table:table-cell office:value-type="float" office:value="1250.5"><text:p>1250.5</text:p></table:table-cell>
          <table:table-cell office:value-type="boolean" office:boolean-value="true"><text:p>TRUE</text:p></table:table-cell>
        </table:table-row>
      </table:table>
      <table:table table:name="Notes">
        <table:table-row>
          <table:table-cell office:value-type="string"><text:p>Q4 OK</text:p></table:table-cell>
        </table:table-row>
      </table:table>
    </office:spreadsheet>
  </office:body>
</office:document-content>"#,
        )
        .unwrap();
        zip.finish().unwrap();
    }
    cursor.into_inner()
}

#[test]
fn excel_column_labels_and_float_formatting() {
    assert_eq!(excel_column_label(0), "A");
    assert_eq!(excel_column_label(25), "Z");
    assert_eq!(excel_column_label(26), "AA");
    assert_eq!(excel_column_label(27), "AB");
    assert_eq!(excel_column_label(199), "GR");

    assert_eq!(format_excel_float(0.0), "0");
    assert_eq!(format_excel_float(-0.0), "0");
    assert_eq!(format_excel_float(42.0), "42");
    assert_eq!(format_excel_float(-100.0), "-100");
    assert_eq!(format_excel_float(0.1 + 0.2), "0.3");
    assert_eq!(format_excel_float(19.990000000000002), "19.99");
    assert_eq!(format_excel_float(123_456.789), "123456.789");
    assert_eq!(format_excel_float(0.00001), "0.00001");
    assert_eq!(format_excel_float(1e-7), "1e-7");
    assert_eq!(format_excel_float(1e16), "1e16");
    assert_eq!(format_excel_float(999_999_999_999_999.0), "999999999999999");
    assert_eq!(format_excel_float(f64::NAN), "NaN");
}

#[test]
fn parses_multisheet_xlsx_with_types_dates_utf8_errors_and_switching() {
    let sheet1 = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="s"><v>0</v></c>
      <c r="B1" t="s"><v>1</v></c>
      <c r="C1" t="s"><v>2</v></c>
      <c r="D1" t="s"><v>3</v></c>
      <c r="E1" t="s"><v>4</v></c>
      <c r="F1" t="s"><v>5</v></c>
      <c r="G1" t="s"><v>6</v></c>
    </row>
    <row r="2">
      <c r="A2" t="inlineStr"><is><t>华东区&#10;上海</t></is></c>
      <c r="B2"><v>0.30000000000000004</v></c>
      <c r="C2" s="1"><v>45678</v></c>
      <c r="D2" s="2"><v>45678.5</v></c>
      <c r="E2" s="3"><v>0.375</v></c>
      <c r="F2" t="b"><v>1</v></c>
      <c r="G2" t="e"><v>#DIV/0!</v></c>
    </row>
    <row r="3">
      <c r="A3" t="s"><v>7</v></c>
      <c r="B3"><v>42</v></c>
      <c r="F3" t="b"><v>0</v></c>
      <c r="G3" t="e"><v>#N/A</v></c>
    </row>
  </sheetData>
</worksheet>"#;

    let sheet2 = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>汇总项</t></is></c>
      <c r="B1"><v>8888</v></c>
    </row>
  </sheetData>
</worksheet>"#;

    let sheet3 = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData/>
</worksheet>"#;

    let xlsx = build_xlsx(
        &[("Sales", sheet1), ("财务汇总", sheet2), ("Empty", sheet3)],
        &[
            "区域",
            "金额",
            "日期",
            "时间戳",
            "时刻",
            "已核对",
            "状态",
            "华南区",
        ],
    );

    let temp = tempfile::tempdir().unwrap();
    let (root, dir) = open_test_dir(&temp);
    std::fs::write(root.join("report.xlsx"), &xlsx).unwrap();
    let wp = WorkspacePath::from_bytes(b"report.xlsx").unwrap();
    let cancel = AtomicBool::new(false);

    let SpreadsheetCapture::Ready(first) = dir
        .preview_permitted_spreadsheet(&wp, &default_opts(), None, &cancel)
        .unwrap()
    else {
        panic!("expected Ready preview");
    };

    assert_eq!(first.sheets, vec!["Sales", "财务汇总", "Empty"]);
    assert_eq!(first.total_sheets, 3);
    assert!(!first.sheets_truncated);
    assert_eq!(first.active_sheet, "Sales");
    assert_eq!(first.active_sheet_index, 0);
    assert_eq!(first.headers, vec!["A", "B", "C", "D", "E", "F", "G"]);
    assert_eq!(first.total_rows, 3);
    assert_eq!(first.total_cols, 7);
    assert!(!first.rows_truncated);
    assert!(!first.cols_truncated);
    assert!(!first.cells_truncated);
    assert!(!first.has_more_rows);
    assert_eq!(
        first.rows[0],
        vec!["区域", "金额", "日期", "时间戳", "时刻", "已核对", "状态"]
    );
    assert_eq!(
        first.rows[1],
        vec![
            "华东区 上海",
            "0.3",
            "2025-01-21",
            "2025-01-21 12:00:00",
            "09:00:00",
            "TRUE",
            "#DIV/0!"
        ]
    );
    assert_eq!(
        first.rows[2],
        vec!["华南区", "42", "", "", "", "FALSE", "#N/A"]
    );

    // Switch to second sheet using pinned version.
    let second_opts = SpreadsheetReadOptions {
        sheet: Some("财务汇总".into()),
        row_offset: 0,
        row_limit: 50,
        expected_version: Some(first.version.clone()),
    };
    let SpreadsheetCapture::Ready(second) = dir
        .preview_permitted_spreadsheet(&wp, &second_opts, None, &cancel)
        .unwrap()
    else {
        panic!("expected Ready for second sheet");
    };
    assert_eq!(second.active_sheet, "财务汇总");
    assert_eq!(second.active_sheet_index, 1);
    assert_eq!(second.rows, vec![vec!["汇总项", "8888"]]);

    // Switch to empty sheet.
    let empty_opts = SpreadsheetReadOptions {
        sheet: Some("Empty".into()),
        ..default_opts()
    };
    let SpreadsheetCapture::Ready(empty) = dir
        .preview_permitted_spreadsheet(&wp, &empty_opts, None, &cancel)
        .unwrap()
    else {
        panic!("expected Ready for empty sheet");
    };
    assert_eq!(empty.active_sheet, "Empty");
    assert_eq!(empty.total_rows, 0);
    assert_eq!(empty.total_cols, 0);
    assert!(empty.rows.is_empty());
    assert!(empty.headers.is_empty());

    // Unknown sheet name falls back to first sheet.
    let fallback_opts = SpreadsheetReadOptions {
        sheet: Some("DoesNotExist".into()),
        ..default_opts()
    };
    let SpreadsheetCapture::Ready(fallback) = dir
        .preview_permitted_spreadsheet(&wp, &fallback_opts, None, &cancel)
        .unwrap()
    else {
        panic!("expected Ready fallback");
    };
    assert_eq!(fallback.active_sheet, "Sales");
}

#[test]
fn parses_ods_multisheet_workbook() {
    let ods = build_ods();
    let temp = tempfile::tempdir().unwrap();
    let (root, dir) = open_test_dir(&temp);
    std::fs::write(root.join("budget.ods"), &ods).unwrap();
    let wp = WorkspacePath::from_bytes(b"budget.ods").unwrap();
    let cancel = AtomicBool::new(false);

    let SpreadsheetCapture::Ready(preview) = dir
        .preview_permitted_spreadsheet(&wp, &default_opts(), None, &cancel)
        .unwrap()
    else {
        panic!("expected Ready ODS preview");
    };
    assert_eq!(preview.sheets, vec!["Budget", "Notes"]);
    assert_eq!(preview.active_sheet, "Budget");
    assert_eq!(preview.rows, vec![vec!["Item", "1250.5", "TRUE"]]);

    let notes_opts = SpreadsheetReadOptions {
        sheet: Some("Notes".into()),
        ..default_opts()
    };
    let SpreadsheetCapture::Ready(notes) = dir
        .preview_permitted_spreadsheet(&wp, &notes_opts, None, &cancel)
        .unwrap()
    else {
        panic!("expected Ready ODS second sheet");
    };
    assert_eq!(notes.active_sheet, "Notes");
    assert_eq!(notes.rows, vec![vec!["Q4 OK"]]);
}

#[test]
fn enforces_row_col_sheet_cell_truncation_and_pagination() {
    // 1. Over 20,000 rows + pagination check.
    let mut big_rows = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
    );
    for r in 1..=20_025_u32 {
        if r <= 5 || r >= 19_998 {
            big_rows.push_str(&format!(r#"<row r="{r}"><c r="A{r}"><v>{r}</v></c></row>"#));
        }
    }
    big_rows.push_str("</sheetData></worksheet>");

    // 2. Wide sheet: 205 columns + oversized single cell.
    let mut wide_sheet = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1">"#,
    );
    let long_cell = "x".repeat(MAX_SPREADSHEET_CELL_CHARS + 50);
    wide_sheet.push_str(&format!(
        r#"<c r="A1" t="inlineStr"><is><t>{long_cell}</t></is></c>"#
    ));
    for c in 1..205_u32 {
        let label = excel_column_label(c);
        wide_sheet.push_str(&format!(r#"<c r="{label}1"><v>{c}</v></c>"#));
    }
    wide_sheet.push_str("</row></sheetData></worksheet>");

    // 3. Sparse coordinate bomb: A1 and XFD1048576.
    let sparse_bomb = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"><c r="A1" t="inlineStr"><is><t>safe</t></is></c></row>
    <row r="1048576"><c r="XFD1048576" t="inlineStr"><is><t>far</t></is></c></row>
  </sheetData>
</worksheet>"#;

    let xlsx = build_xlsx(
        &[
            ("ManyRows", &big_rows),
            ("Wide", &wide_sheet),
            ("SparseBomb", sparse_bomb),
        ],
        &[],
    );
    let temp = tempfile::tempdir().unwrap();
    let (root, dir) = open_test_dir(&temp);
    std::fs::write(root.join("bounds.xlsx"), &xlsx).unwrap();
    let wp = WorkspacePath::from_bytes(b"bounds.xlsx").unwrap();
    let cancel = AtomicBool::new(false);

    // First page of ManyRows.
    let opts0 = SpreadsheetReadOptions {
        sheet: Some("ManyRows".into()),
        row_offset: 0,
        row_limit: 10,
        expected_version: None,
    };
    let SpreadsheetCapture::Ready(p0) = dir
        .preview_permitted_spreadsheet(&wp, &opts0, None, &cancel)
        .unwrap()
    else {
        panic!("expected Ready");
    };
    assert_eq!(p0.total_rows, MAX_SPREADSHEET_ROWS);
    assert!(p0.rows_truncated);
    assert_eq!(p0.omitted_rows, 25);
    assert_eq!(p0.rows.len(), 10);
    assert!(p0.has_more_rows);
    assert_eq!(p0.rows[0], vec!["1"]);

    // Last page of ManyRows.
    let opts_tail = SpreadsheetReadOptions {
        sheet: Some("ManyRows".into()),
        row_offset: 19_995,
        row_limit: 10,
        expected_version: Some(p0.version.clone()),
    };
    let SpreadsheetCapture::Ready(ptail) = dir
        .preview_permitted_spreadsheet(&wp, &opts_tail, None, &cancel)
        .unwrap()
    else {
        panic!("expected Ready tail");
    };
    assert_eq!(ptail.row_offset, 19_995);
    assert_eq!(ptail.rows.len(), 5);
    assert!(!ptail.has_more_rows);
    assert_eq!(ptail.rows[2], vec!["19998"]);
    assert_eq!(ptail.rows[4], vec!["20000"]);

    // Wide sheet + giant cell truncation.
    let opts_wide = SpreadsheetReadOptions {
        sheet: Some("Wide".into()),
        row_offset: 0,
        row_limit: 10,
        expected_version: None,
    };
    let SpreadsheetCapture::Ready(wide) = dir
        .preview_permitted_spreadsheet(&wp, &opts_wide, None, &cancel)
        .unwrap()
    else {
        panic!("expected Ready wide");
    };
    assert_eq!(wide.total_cols, MAX_SPREADSHEET_COLS);
    assert!(wide.cols_truncated);
    assert_eq!(wide.omitted_cols, 5);
    assert!(wide.cells_truncated);
    assert_eq!(
        wide.rows[0][0].chars().count(),
        MAX_SPREADSHEET_CELL_CHARS + 1
    );
    assert!(wide.rows[0][0].ends_with('…'));

    // Sparse coordinate bomb does not OOM and reports truncation cleanly.
    let opts_bomb = SpreadsheetReadOptions {
        sheet: Some("SparseBomb".into()),
        row_offset: 0,
        row_limit: 10,
        expected_version: None,
    };
    let SpreadsheetCapture::Ready(bomb) = dir
        .preview_permitted_spreadsheet(&wp, &opts_bomb, None, &cancel)
        .unwrap()
    else {
        panic!("expected Ready sparse bomb");
    };
    assert_eq!(bomb.total_rows, 1);
    assert_eq!(bomb.total_cols, 1);
    assert!(bomb.rows_truncated);
    assert!(bomb.cols_truncated);
    assert_eq!(bomb.rows, vec![vec!["safe"]]);
}

#[test]
fn caps_sheet_list_at_max_sheets() {
    let empty_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData/></worksheet>"#;
    let names: Vec<String> = (1..=66).map(|i| format!("S{i}")).collect();
    let pairs: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), empty_xml)).collect();
    let xlsx = build_xlsx(&pairs, &[]);

    let temp = tempfile::tempdir().unwrap();
    let (root, dir) = open_test_dir(&temp);
    std::fs::write(root.join("many_sheets.xlsx"), &xlsx).unwrap();
    let wp = WorkspacePath::from_bytes(b"many_sheets.xlsx").unwrap();
    let cancel = AtomicBool::new(false);

    let SpreadsheetCapture::Ready(preview) = dir
        .preview_permitted_spreadsheet(&wp, &default_opts(), None, &cancel)
        .unwrap()
    else {
        panic!("expected Ready");
    };
    assert_eq!(preview.sheets.len(), MAX_SPREADSHEET_SHEETS);
    assert_eq!(preview.total_sheets, 66);
    assert!(preview.sheets_truncated);
}

#[test]
fn rejects_zip_bomb_corrupted_oversized_and_denied_files() {
    let temp = tempfile::tempdir().unwrap();
    let (root, dir) = open_test_dir(&temp);
    let cancel = AtomicBool::new(false);

    // 1. ZIP bomb: highly compressible zero payload exceeding MAX_ZIP_SINGLE_ENTRY_UNCOMPRESSED_BYTES.
    let mut bomb_cursor = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut bomb_cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("xl/worksheets/sheet1.xml", opts).unwrap();
        let zeros = vec![0_u8; 1024 * 1024];
        for _ in 0..65 {
            zip.write_all(&zeros).unwrap();
        }
        zip.finish().unwrap();
    }
    let bomb_bytes = bomb_cursor.into_inner();
    assert!(
        bomb_bytes.len() < 512 * 1024,
        "bomb payload should stay tiny on disk"
    );
    std::fs::write(root.join("bomb.xlsx"), &bomb_bytes).unwrap();
    let bomb_wp = WorkspacePath::from_bytes(b"bomb.xlsx").unwrap();
    assert_eq!(
        dir.preview_permitted_spreadsheet(&bomb_wp, &default_opts(), None, &cancel)
            .unwrap(),
        SpreadsheetCapture::Invalid {
            reason: SpreadsheetInvalidReason::UnsafeArchive,
            bytes: bomb_bytes.len() as u64,
        }
    );

    // 2. Corrupted file.
    std::fs::write(root.join("corrupt.xlsx"), b"not a valid spreadsheet").unwrap();
    let corrupt_wp = WorkspacePath::from_bytes(b"corrupt.xlsx").unwrap();
    assert_eq!(
        dir.preview_permitted_spreadsheet(&corrupt_wp, &default_opts(), None, &cancel)
            .unwrap(),
        SpreadsheetCapture::Invalid {
            reason: SpreadsheetInvalidReason::Corrupted,
            bytes: 23,
        }
    );

    // 3. Oversized file (> 32 MiB) via sparse file.
    let huge_path = root.join("huge.xlsx");
    let f = std::fs::File::create(&huge_path).unwrap();
    f.set_len(MAX_SPREADSHEET_FILE_BYTES + 1).unwrap();
    let huge_wp = WorkspacePath::from_bytes(b"huge.xlsx").unwrap();
    assert_eq!(
        dir.preview_permitted_spreadsheet(&huge_wp, &default_opts(), None, &cancel)
            .unwrap(),
        SpreadsheetCapture::TooLarge {
            bytes: MAX_SPREADSHEET_FILE_BYTES + 1,
            max_bytes: MAX_SPREADSHEET_FILE_BYTES,
        }
    );

    // 4. Absent & directory.
    let missing_wp = WorkspacePath::from_bytes(b"missing.xlsx").unwrap();
    assert_eq!(
        dir.preview_permitted_spreadsheet(&missing_wp, &default_opts(), None, &cancel)
            .unwrap(),
        SpreadsheetCapture::Absent
    );
    std::fs::create_dir(root.join("dir.xlsx")).unwrap();
    let dir_wp = WorkspacePath::from_bytes(b"dir.xlsx").unwrap();
    assert_eq!(
        dir.preview_permitted_spreadsheet(&dir_wp, &default_opts(), None, &cancel)
            .unwrap(),
        SpreadsheetCapture::Unsupported {
            file_kind: FileKind::Directory,
        }
    );

    // 5. Permission policy denied.
    let secret_path = root.join("secret.xlsx");
    std::fs::write(&secret_path, b"irrelevant").unwrap();
    let secret_wp = WorkspacePath::from_bytes(b"secret.xlsx").unwrap();
    let policy = maka_sandbox::filesystem::Policy {
        default: maka_sandbox::filesystem::Access::Deny,
        rules: vec![
            maka_sandbox::filesystem::Rule::subtree(&root, maka_sandbox::filesystem::Access::Read),
            maka_sandbox::filesystem::Rule::exact(
                secret_path.clone(),
                maka_sandbox::filesystem::Access::Deny,
            ),
        ],
        deny_globs: vec![],
    }
    .compile()
    .unwrap();
    let err = dir
        .preview_permitted_spreadsheet(&secret_wp, &default_opts(), Some(&policy), &cancel)
        .unwrap_err();
    assert_eq!(err.to_string(), "files_private");

    // 6. Cancellation.
    let cancelled = AtomicBool::new(true);
    let err = dir
        .preview_permitted_spreadsheet(&corrupt_wp, &default_opts(), None, &cancelled)
        .unwrap_err();
    assert_eq!(err.to_string(), "files_cancelled");
}

#[test]
fn external_spreadsheet_preview_and_version_mismatch() {
    let sheet = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData><row r="1"><c r="A1"><v>7</v></c></row></sheetData>
</worksheet>"#;
    let xlsx = build_xlsx(&[("Ext", sheet)], &[]);

    let temp = tempfile::tempdir().unwrap();
    let ext_path = dunce::canonicalize(temp.path())
        .unwrap()
        .join("outside.xlsx");
    std::fs::write(&ext_path, &xlsx).unwrap();
    let cancel = AtomicBool::new(false);

    // Relative path rejected.
    let rel_err = Directory::preview_external_spreadsheet(
        Path::new("outside.xlsx"),
        &default_opts(),
        &cancel,
    )
    .unwrap_err();
    assert_eq!(rel_err.to_string(), "files_invalid_path");

    // Valid external file works.
    let SpreadsheetCapture::Ready(preview) =
        Directory::preview_external_spreadsheet(&ext_path, &default_opts(), &cancel).unwrap()
    else {
        panic!("expected Ready external preview");
    };
    assert_eq!(preview.active_sheet, "Ext");
    assert_eq!(preview.rows, vec![vec!["7"]]);

    // Version mismatch returns current_version without parsing.
    let stale_opts = SpreadsheetReadOptions {
        expected_version: Some(
            "sha256:0000000000000000000000000000000000000000000000000000000000000000".into(),
        ),
        ..default_opts()
    };
    let SpreadsheetCapture::VersionMismatch {
        current_version,
        total_bytes,
    } = Directory::preview_external_spreadsheet(&ext_path, &stale_opts, &cancel).unwrap()
    else {
        panic!("expected VersionMismatch");
    };
    assert_eq!(current_version, preview.version);
    assert_eq!(total_bytes, xlsx.len() as u64);
}
