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
use std::io::{Cursor, Write};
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
    assert!(matches!(
        dir.read_permitted_file_range(&wp, 0, 1, Some(&first.version), None, &cancel)
            .unwrap(),
        FileRangeCapture::Ready(_)
    ));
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
    assert_eq!(first.row_offset + first.rows.len() as u32, first.total_rows);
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
    assert!(p0.row_offset + (p0.rows.len() as u32) < p0.total_rows);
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
    assert_eq!(
        ptail.row_offset + (ptail.rows.len() as u32),
        ptail.total_rows
    );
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

    // 1. ZIP bomb: highly compressible zero payload in eager workbook.xml exceeding MAX_OOXML_METADATA_ENTRY_BYTES.
    let mut bomb_cursor = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut bomb_cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("xl/workbook.xml", opts).unwrap();
        let zeros = vec![0_u8; 1024 * 1024];
        for _ in 0..17 {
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
    assert!(matches!(
        Directory::read_external_file_range(&ext_path, 0, 1, Some(&preview.version), &cancel)
            .unwrap(),
        FileRangeCapture::Ready(_)
    ));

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
    std::fs::write(&ext_path, b"changed").unwrap();
    assert!(matches!(
        Directory::read_external_file_range(&ext_path, 0, 1, Some(&preview.version), &cancel)
            .unwrap(),
        FileRangeCapture::VersionMismatch { .. }
    ));
}

/// Build a minimal valid OLE2 Compound File (CFB v3, 512-byte sectors) containing one named stream.
fn build_minimal_ole2_cfb(stream_name: &str, stream_data: &[u8]) -> Vec<u8> {
    // Layout (512-byte sectors):
    // Header (512B) | Sector 0: FAT | Sector 1: Directory | Sector 2..: Stream data
    let data_sectors = stream_data.len().div_ceil(512).max(1);
    let mut out = vec![0_u8; 512 * (3 + data_sectors)];

    // CFB Header
    out[0..8].copy_from_slice(b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1");
    out[24..26].copy_from_slice(&0x003Eu16.to_le_bytes()); // minor version
    out[26..28].copy_from_slice(&0x0003u16.to_le_bytes()); // major version 3
    out[28..30].copy_from_slice(&0xFFFEu16.to_le_bytes()); // little endian
    out[30..32].copy_from_slice(&9u16.to_le_bytes()); // sector shift = 512B
    out[32..34].copy_from_slice(&6u16.to_le_bytes()); // mini sector shift = 64B
    out[44..48].copy_from_slice(&1u32.to_le_bytes()); // total FAT sectors
    out[48..52].copy_from_slice(&1u32.to_le_bytes()); // first directory sector = 1
    out[56..60].copy_from_slice(&4096u32.to_le_bytes()); // mini stream cutoff
    out[60..64].copy_from_slice(&0xFFFFFFFEu32.to_le_bytes()); // first mini FAT = ENDOFCHAIN
    out[68..72].copy_from_slice(&0xFFFFFFFEu32.to_le_bytes()); // first DIFAT = ENDOFCHAIN
    out[76..80].copy_from_slice(&0u32.to_le_bytes()); // DIFAT[0] = sector 0
    for i in 1..109 {
        let off = 76 + i * 4;
        out[off..off + 4].copy_from_slice(&0xFFFFFFFFu32.to_le_bytes()); // FREESECT
    }

    // Sector 0: FAT
    let fat = &mut out[512..1024];
    for chunk in fat.as_chunks_mut::<4>().0 {
        chunk.copy_from_slice(&0xFFFFFFFFu32.to_le_bytes());
    }
    fat[0..4].copy_from_slice(&0xFFFFFFFDu32.to_le_bytes()); // sector 0 = FATSECT
    fat[4..8].copy_from_slice(&0xFFFFFFFEu32.to_le_bytes()); // sector 1 = ENDOFCHAIN (Directory)
    for i in 0..data_sectors {
        let sec = 2 + i;
        let next = if i + 1 < data_sectors {
            (sec + 1) as u32
        } else {
            0xFFFFFFFEu32
        };
        fat[sec * 4..sec * 4 + 4].copy_from_slice(&next.to_le_bytes());
    }

    // Sector 1: Directory (Entry 0 = Root Entry, Entry 1 = stream_name)
    let dir = &mut out[1024..1536];
    let write_dir_entry =
        |slot: &mut [u8], name: &str, obj_type: u8, child_id: u32, start_sec: u32, size: u32| {
            let utf16: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            for (i, ch) in utf16.iter().enumerate() {
                slot[i * 2..i * 2 + 2].copy_from_slice(&ch.to_le_bytes());
            }
            slot[64..66].copy_from_slice(&((utf16.len() * 2) as u16).to_le_bytes());
            slot[66] = obj_type;
            slot[67] = 1; // black node
            slot[68..72].copy_from_slice(&0xFFFFFFFFu32.to_le_bytes()); // left sibling
            slot[72..76].copy_from_slice(&0xFFFFFFFFu32.to_le_bytes()); // right sibling
            slot[76..80].copy_from_slice(&child_id.to_le_bytes());
            slot[116..120].copy_from_slice(&start_sec.to_le_bytes());
            slot[120..124].copy_from_slice(&size.to_le_bytes());
        };
    write_dir_entry(&mut dir[0..128], "Root Entry", 5, 1, 0xFFFFFFFE, 0);
    // Ensure size >= 4096 so CFB reads from regular sectors rather than mini-stream.
    let padded_len = stream_data.len().max(4096) as u32;
    let total_needed_sectors = (padded_len as usize).div_ceil(512);
    if total_needed_sectors > data_sectors {
        out.resize(512 * (3 + total_needed_sectors), 0);
        let fat2 = &mut out[512..1024];
        for i in 0..total_needed_sectors {
            let sec = 2 + i;
            let next = if i + 1 < total_needed_sectors {
                (sec + 1) as u32
            } else {
                0xFFFFFFFEu32
            };
            fat2[sec * 4..sec * 4 + 4].copy_from_slice(&next.to_le_bytes());
        }
    }
    write_dir_entry(
        &mut out[1024 + 128..1024 + 256],
        stream_name,
        2,
        0xFFFFFFFF,
        2,
        padded_len,
    );
    out[1536..1536 + stream_data.len()].copy_from_slice(stream_data);
    out
}

/// Build a minimal valid BIFF8 .xls workbook stream with one sheet containing cells at the given positions.
fn build_biff8_xls(cells: &[(u16, u16, f64)]) -> Vec<u8> {
    let mut wb = Vec::new();
    let push_rec = |buf: &mut Vec<u8>, id: u16, payload: &[u8]| {
        buf.extend_from_slice(&id.to_le_bytes());
        buf.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        buf.extend_from_slice(payload);
    };

    // Workbook Globals BOF (0x0809, BIFF8, type=0x0005)
    let mut bof = [0_u8; 16];
    bof[0..2].copy_from_slice(&0x0600u16.to_le_bytes());
    bof[2..4].copy_from_slice(&0x0005u16.to_le_bytes());
    push_rec(&mut wb, 0x0809, &bof);

    // BoundSheet8 (0x0085): offset placeholder (4B), flags (2B), name len=5 (1B), flags=0 (1B), "Sheet"
    let boundsheet_offset_pos = wb.len() + 4;
    let mut bs = Vec::new();
    bs.extend_from_slice(&0u32.to_le_bytes());
    bs.extend_from_slice(&0u16.to_le_bytes());
    bs.push(5); // cch
    bs.push(0); // compressed ASCII
    bs.extend_from_slice(b"Sheet");
    push_rec(&mut wb, 0x0085, &bs);

    // Globals EOF (0x000A)
    push_rec(&mut wb, 0x000A, &[]);

    // Patch BoundSheet8 stream offset to start of worksheet substream
    let sheet_offset = wb.len() as u32;
    wb[boundsheet_offset_pos..boundsheet_offset_pos + 4]
        .copy_from_slice(&sheet_offset.to_le_bytes());

    // Worksheet BOF (0x0809, BIFF8, type=0x0010)
    bof[2..4].copy_from_slice(&0x0010u16.to_le_bytes());
    push_rec(&mut wb, 0x0809, &bof);

    // NUMBER records (0x0203): row (2B), col (2B), xf (2B), f64 (8B)
    for &(row, col, val) in cells {
        let mut num = [0_u8; 14];
        num[0..2].copy_from_slice(&row.to_le_bytes());
        num[2..4].copy_from_slice(&col.to_le_bytes());
        num[6..14].copy_from_slice(&val.to_le_bytes());
        push_rec(&mut wb, 0x0203, &num);
    }

    // Worksheet EOF (0x000A)
    push_rec(&mut wb, 0x000A, &[]);

    build_minimal_ole2_cfb("Workbook", &wb)
}

#[test]
fn rejects_sfx_prefixed_zip_bombs_for_xlsx_and_ods() {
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
    let mut sfx_payload = vec![0x00_u8];
    sfx_payload.extend_from_slice(&bomb_cursor.into_inner());

    let temp = tempfile::tempdir().unwrap();
    let (root, dir) = open_test_dir(&temp);
    let cancel = AtomicBool::new(false);

    for filename in ["sfx.xlsx", "sfx.ods", "sfx.xlsb"] {
        std::fs::write(root.join(filename), &sfx_payload).unwrap();
        let wp = WorkspacePath::from_bytes(filename.as_bytes()).unwrap();
        assert_eq!(
            dir.preview_permitted_spreadsheet(&wp, &default_opts(), None, &cancel)
                .unwrap(),
            SpreadsheetCapture::Invalid {
                reason: SpreadsheetInvalidReason::UnsafeArchive,
                bytes: sfx_payload.len() as u64,
            },
            "SFX preamble must not bypass ZIP guard for {filename}"
        );
    }
}

#[test]
fn bounds_shared_string_amplification_and_single_row_json_payload() {
    // 1 shared string of 4,096 4-byte UTF-8 emojis (16 KiB) referenced across 200 cols x 200 rows.
    let emoji_cell = "🚀".repeat(MAX_SPREADSHEET_CELL_CHARS);
    let mut sheet = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
    );
    for r in 1..=200_u32 {
        sheet.push_str(&format!(r#"<row r="{r}">"#));
        for c in 0..200_u32 {
            let col = excel_column_label(c);
            sheet.push_str(&format!(r#"<c r="{col}{r}" t="s"><v>0</v></c>"#));
        }
        sheet.push_str("</row>");
    }
    sheet.push_str("</sheetData></worksheet>");

    let xlsx = build_xlsx(&[("Amp", &sheet)], &[&emoji_cell]);
    let temp = tempfile::tempdir().unwrap();
    let (root, dir) = open_test_dir(&temp);
    std::fs::write(root.join("amp.xlsx"), &xlsx).unwrap();
    let wp = WorkspacePath::from_bytes(b"amp.xlsx").unwrap();
    let cancel = AtomicBool::new(false);

    let opts = SpreadsheetReadOptions {
        sheet: None,
        row_offset: 0,
        row_limit: MAX_SPREADSHEET_PAGE_ROWS,
        expected_version: None,
    };
    let SpreadsheetCapture::Ready(preview) = dir
        .preview_permitted_spreadsheet(&wp, &opts, None, &cancel)
        .unwrap()
    else {
        panic!("expected Ready preview for shared-string amplification sheet");
    };
    assert_eq!(preview.total_rows, 200);
    assert_eq!(preview.total_cols, 200);
    assert!(preview.cells_truncated);
    assert!(!preview.rows.is_empty());
    let serialized_rows = serde_json::to_vec(&preview.rows).unwrap();
    assert!(
        serialized_rows.len() <= MAX_SPREADSHEET_SINGLE_ROW_JSON_BYTES + 16 * 1024,
        "serialized page rows ({} bytes) must stay well under 2 MiB WebSocket cap",
        serialized_rows.len()
    );
}

#[test]
fn bounds_ods_massive_repeat_attributes_without_oom() {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut cursor);
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("mimetype", stored).unwrap();
        zip.write_all(b"application/vnd.oasis.opendocument.spreadsheet")
            .unwrap();
        zip.start_file("content.xml", deflated).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
  <office:body>
    <office:spreadsheet>
      <table:table table:name="HugeRepeat">
        <table:table-row table:number-rows-repeated="100000">
          <table:table-cell office:value-type="string" table:number-columns-repeated="999"><text:p>A&amp;B</text:p></table:table-cell>
        </table:table-row>
      </table:table>
    </office:spreadsheet>
  </office:body>
</office:document-content>"#,
        )
        .unwrap();
        zip.finish().unwrap();
    }
    let ods_bytes = cursor.into_inner();
    assert!(ods_bytes.len() < 2048);

    let temp = tempfile::tempdir().unwrap();
    let (root, dir) = open_test_dir(&temp);
    std::fs::write(root.join("repeat_bomb.ods"), &ods_bytes).unwrap();
    let wp = WorkspacePath::from_bytes(b"repeat_bomb.ods").unwrap();
    let cancel = AtomicBool::new(false);

    let opts = SpreadsheetReadOptions {
        sheet: None,
        row_offset: 0,
        row_limit: 5,
        expected_version: None,
    };
    let SpreadsheetCapture::Ready(preview) = dir
        .preview_permitted_spreadsheet(&wp, &opts, None, &cancel)
        .unwrap()
    else {
        panic!("expected Ready preview for repeated ODS");
    };
    assert_eq!(preview.total_rows, MAX_SPREADSHEET_ROWS);
    assert_eq!(preview.total_cols, MAX_SPREADSHEET_COLS);
    assert!(preview.rows_truncated);
    assert!(preview.cols_truncated);
    assert_eq!(preview.omitted_rows, 80_000);
    assert_eq!(preview.omitted_cols, 799);
    assert_eq!(preview.rows.len(), 5);
    assert_eq!(preview.rows[0][0], "A&B");
    assert_eq!(preview.rows[4][199], "A&B");
}

#[test]
fn rejects_oversized_shared_strings_and_skips_unreferenced_media() {
    let temp = tempfile::tempdir().unwrap();
    let (root, dir) = open_test_dir(&temp);
    let cancel = AtomicBool::new(false);

    // 1. Oversized sharedStrings.xml (> 32 MiB) must be rejected as UnsafeArchive.
    let mut sst_bomb = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut sst_bomb);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("xl/sharedStrings.xml", opts).unwrap();
        let chunk = vec![b'a'; 1024 * 1024];
        for _ in 0..33 {
            zip.write_all(&chunk).unwrap();
        }
        zip.finish().unwrap();
    }
    let sst_bytes = sst_bomb.into_inner();
    std::fs::write(root.join("big_sst.xlsx"), &sst_bytes).unwrap();
    let sst_wp = WorkspacePath::from_bytes(b"big_sst.xlsx").unwrap();
    assert_eq!(
        dir.preview_permitted_spreadsheet(&sst_wp, &default_opts(), None, &cancel)
            .unwrap(),
        SpreadsheetCapture::Invalid {
            reason: SpreadsheetInvalidReason::UnsafeArchive,
            bytes: sst_bytes.len() as u64,
        }
    );

    // 2. Valid workbook with a large unreferenced xl/media/huge.png still opens cleanly because
    // selective OOXML validation does not decompress unreferenced media assets.
    let sheet1 = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Clean</t></is></c></row></sheetData>
</worksheet>"#;
    let base_xlsx = build_xlsx(&[("Sheet1", sheet1)], &[]);
    let mut with_media = Cursor::new(Vec::new());
    {
        let mut src = zip::ZipArchive::new(Cursor::new(&base_xlsx)).unwrap();
        let mut dst = zip::ZipWriter::new(&mut with_media);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for i in 0..src.len() {
            let mut f = src.by_index(i).unwrap();
            let mut data = Vec::new();
            f.read_to_end(&mut data).unwrap();
            dst.start_file(f.name().unwrap().into_owned(), opts)
                .unwrap();
            dst.write_all(&data).unwrap();
        }
        dst.start_file("xl/media/huge.png", opts).unwrap();
        let chunk = vec![0_u8; 1024 * 1024];
        for _ in 0..70 {
            dst.write_all(&chunk).unwrap();
        }
        dst.finish().unwrap();
    }
    let media_bytes = with_media.into_inner();
    std::fs::write(root.join("with_media.xlsx"), &media_bytes).unwrap();
    let media_wp = WorkspacePath::from_bytes(b"with_media.xlsx").unwrap();
    let SpreadsheetCapture::Ready(preview) = dir
        .preview_permitted_spreadsheet(&media_wp, &default_opts(), None, &cancel)
        .unwrap()
    else {
        panic!("expected Ready preview when unreferenced media is present");
    };
    assert_eq!(preview.rows, vec![vec!["Clean"]]);
}

#[test]
fn detects_ole2_encrypted_ooxml_and_rejects_sparse_xls_cell_bomb() {
    let temp = tempfile::tempdir().unwrap();
    let (root, dir) = open_test_dir(&temp);
    let cancel = AtomicBool::new(false);

    // 1. OLE2 container with EncryptedPackage stream -> PasswordProtected.
    let encrypted = build_minimal_ole2_cfb("EncryptedPackage", b"encrypted-ooxml-payload");
    std::fs::write(root.join("locked.xlsx"), &encrypted).unwrap();
    let locked_wp = WorkspacePath::from_bytes(b"locked.xlsx").unwrap();
    assert_eq!(
        dir.preview_permitted_spreadsheet(&locked_wp, &default_opts(), None, &cancel)
            .unwrap(),
        SpreadsheetCapture::Invalid {
            reason: SpreadsheetInvalidReason::PasswordProtected,
            bytes: encrypted.len() as u64,
        }
    );

    // 2. Valid small .xls parses cleanly.
    let small_xls = build_biff8_xls(&[(0, 0, 12.5), (1, 1, 99.0)]);
    std::fs::write(root.join("small.xls"), &small_xls).unwrap();
    let small_wp = WorkspacePath::from_bytes(b"small.xls").unwrap();
    let SpreadsheetCapture::Ready(xls_preview) = dir
        .preview_permitted_spreadsheet(&small_wp, &default_opts(), None, &cancel)
        .unwrap()
    else {
        panic!("expected Ready for valid .xls");
    };
    assert_eq!(xls_preview.rows[0], vec!["12.5", ""]);
    assert_eq!(xls_preview.rows[1], vec!["", "99"]);

    // 3. Sparse .xls coordinate bomb (A1 + IV65536 = 16,777,216 dense cells > MAX_XLS_CELLS) -> UnsafeArchive.
    let bomb_xls = build_biff8_xls(&[(0, 0, 1.0), (65535, 255, 2.0)]);
    std::fs::write(root.join("sparse.xls"), &bomb_xls).unwrap();
    let bomb_wp = WorkspacePath::from_bytes(b"sparse.xls").unwrap();
    assert_eq!(
        dir.preview_permitted_spreadsheet(&bomb_wp, &default_opts(), None, &cancel)
            .unwrap(),
        SpreadsheetCapture::Invalid {
            reason: SpreadsheetInvalidReason::UnsafeArchive,
            bytes: bomb_xls.len() as u64,
        }
    );
}

#[test]
fn mid_parse_cancellation_returns_files_cancelled_not_corrupted() {
    let mut buf = vec![0_u8; CANCELLABLE_READ_QUANTUM * 4];
    let cancel = AtomicBool::new(false);
    let mut cursor = CancellableCursor::new(&buf, &cancel);

    let mut chunk = [0_u8; CANCELLABLE_READ_QUANTUM];
    assert_eq!(cursor.read(&mut chunk).unwrap(), CANCELLABLE_READ_QUANTUM);
    cancel.store(true, Ordering::Relaxed);
    let err = cursor.read(&mut chunk).unwrap_err();
    assert_ne!(err.kind(), io::ErrorKind::Interrupted);
    assert_eq!(err.to_string(), "files_cancelled");

    // Verify parse_with_format surfaces files_cancelled when cancel flips mid-parse.
    let sheet = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData>
</worksheet>"#;
    buf = build_xlsx(&[("S1", sheet)], &[]);
    let err = parse_with_format(&buf, WorkbookFormat::Xlsx, "v1", &default_opts(), &cancel)
        .err()
        .expect("cancelled parse must return Err(files_cancelled)");
    assert_eq!(err.to_string(), "files_cancelled");
}

#[test]
fn blocks_ooxml_theme_multi_office_doc_and_xlsb_external_link_bombs() {
    let temp = tempfile::tempdir().unwrap();
    let (root, dir) = open_test_dir(&temp);
    let cancel = AtomicBool::new(false);

    let simple_sheet = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>ok</t></is></c></row></sheetData>
</worksheet>"#;
    let base_xlsx = build_xlsx(&[("Sheet1", simple_sheet)], &[]);

    // 1. XLSX with oversized xl/theme/theme1.xml (> 16 MiB) must be blocked by streaming check.
    let mut theme_bomb = Cursor::new(Vec::new());
    {
        let mut src = zip::ZipArchive::new(Cursor::new(&base_xlsx)).unwrap();
        let mut dst = zip::ZipWriter::new(&mut theme_bomb);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for i in 0..src.len() {
            let mut f = src.by_index(i).unwrap();
            let mut data = Vec::new();
            f.read_to_end(&mut data).unwrap();
            dst.start_file(f.name().unwrap().into_owned(), opts)
                .unwrap();
            dst.write_all(&data).unwrap();
        }
        dst.start_file("xl/theme/theme1.xml", opts).unwrap();
        let chunk = vec![b' '; 1024 * 1024];
        for _ in 0..17 {
            dst.write_all(&chunk).unwrap();
        }
        dst.finish().unwrap();
    }
    let theme_bytes = theme_bomb.into_inner();
    std::fs::write(root.join("theme_bomb.xlsx"), &theme_bytes).unwrap();
    let theme_wp = WorkspacePath::from_bytes(b"theme_bomb.xlsx").unwrap();
    assert_eq!(
        dir.preview_permitted_spreadsheet(&theme_wp, &default_opts(), None, &cancel)
            .unwrap(),
        SpreadsheetCapture::Invalid {
            reason: SpreadsheetInvalidReason::UnsafeArchive,
            bytes: theme_bytes.len() as u64,
        }
    );

    // 2. Multi-officeDocument _rels/.rels: first points to decoy, last points to custom workbook filename (> 16 MiB).
    let mut multi_rels = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut multi_rels);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("_rels/.rels", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="decoy/workbook.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="real/custom_book.xml"/>
</Relationships>"#,
        )
        .unwrap();
        zip.start_file("decoy/workbook.xml", opts).unwrap();
        zip.write_all(b"<workbook><sheets/></workbook>").unwrap();
        zip.start_file("real/custom_book.xml", opts).unwrap();
        let chunk = vec![b' '; 1024 * 1024];
        for _ in 0..17 {
            zip.write_all(&chunk).unwrap();
        }
        zip.finish().unwrap();
    }
    let multi_bytes = multi_rels.into_inner();
    std::fs::write(root.join("multi_rels.xlsx"), &multi_bytes).unwrap();
    let multi_wp = WorkspacePath::from_bytes(b"multi_rels.xlsx").unwrap();
    assert_eq!(
        dir.preview_permitted_spreadsheet(&multi_wp, &default_opts(), None, &cancel)
            .unwrap(),
        SpreadsheetCapture::Invalid {
            reason: SpreadsheetInvalidReason::UnsafeArchive,
            bytes: multi_bytes.len() as u64,
        }
    );

    // 3. XLSB with decoy _rels/.rels redirect and oversized xl/externalLinks/externalLink1.bin.
    let mut xlsb_bomb = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut xlsb_bomb);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("_rels/.rels", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="decoy/workbook.bin"/>
</Relationships>"#,
        )
        .unwrap();
        zip.start_file("xl/workbook.bin", opts).unwrap();
        zip.write_all(b"dummy").unwrap();
        zip.start_file("xl/_rels/workbook.bin.rels", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdExt" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/externalLink" Target="externalLinks/externalLink1.bin"/>
</Relationships>"#,
        )
        .unwrap();
        zip.start_file("xl/externalLinks/externalLink1.bin", opts)
            .unwrap();
        let chunk = vec![0_u8; 1024 * 1024];
        for _ in 0..17 {
            zip.write_all(&chunk).unwrap();
        }
        zip.finish().unwrap();
    }
    let xlsb_bytes = xlsb_bomb.into_inner();
    std::fs::write(root.join("extlink.xlsb"), &xlsb_bytes).unwrap();
    let xlsb_wp = WorkspacePath::from_bytes(b"extlink.xlsb").unwrap();
    assert_eq!(
        dir.preview_permitted_spreadsheet(&xlsb_wp, &default_opts(), None, &cancel)
            .unwrap(),
        SpreadsheetCapture::Invalid {
            reason: SpreadsheetInvalidReason::UnsafeArchive,
            bytes: xlsb_bytes.len() as u64,
        }
    );
}

#[test]
fn ods_cell_text_ignores_nested_office_annotations() {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut cursor);
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("content.xml", deflated).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
  <office:body>
    <office:spreadsheet>
      <table:table table:name="Sheet1">
        <table:table-row>
          <table:table-cell office:value-type="string">
            <office:annotation><text:p>Internal comment</text:p></office:annotation>
            <text:p>Visible value</text:p>
          </table:table-cell>
        </table:table-row>
      </table:table>
    </office:spreadsheet>
  </office:body>
</office:document-content>"#,
        )
        .unwrap();
        zip.finish().unwrap();
    }
    let temp = tempfile::tempdir().unwrap();
    let (root, dir) = open_test_dir(&temp);
    std::fs::write(root.join("annotated.ods"), cursor.into_inner()).unwrap();
    let wp = WorkspacePath::from_bytes(b"annotated.ods").unwrap();
    let cancel = AtomicBool::new(false);

    let SpreadsheetCapture::Ready(preview) = dir
        .preview_permitted_spreadsheet(&wp, &default_opts(), None, &cancel)
        .unwrap()
    else {
        panic!("expected Ready preview");
    };
    assert_eq!(preview.rows, vec![vec!["Visible value"]]);
}

#[test]
fn blocks_normalized_duplicate_and_backslash_ooxml_zip_shadowing() {
    let temp = tempfile::tempdir().unwrap();
    let (root, dir) = open_test_dir(&temp);
    let cancel = AtomicBool::new(false);

    // 1. Case-shadowing duplicate: benign XL/SHAREDSTRINGS.XML followed by xl/sharedStrings.xml
    // must be rejected as UnsafeArchive rather than letting ZipPathCache pick the second entry.
    let mut dup_cursor = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut dup_cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("XL/SHAREDSTRINGS.XML", opts).unwrap();
        zip.write_all(
            b"<sst xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"/>",
        )
        .unwrap();
        zip.start_file("xl/sharedStrings.xml", opts).unwrap();
        zip.write_all(
            b"<sst xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"/>",
        )
        .unwrap();
        zip.finish().unwrap();
    }
    let dup_bytes = dup_cursor.into_inner();
    std::fs::write(root.join("dup_case.xlsx"), &dup_bytes).unwrap();
    let dup_wp = WorkspacePath::from_bytes(b"dup_case.xlsx").unwrap();
    assert_eq!(
        dir.preview_permitted_spreadsheet(&dup_wp, &default_opts(), None, &cancel)
            .unwrap(),
        SpreadsheetCapture::Invalid {
            reason: SpreadsheetInvalidReason::UnsafeArchive,
            bytes: dup_bytes.len() as u64,
        }
    );

    // 2. Backslash-separated path matching ZipPathCache normalization (xl\styles.xml > 16 MiB).
    let mut backslash_cursor = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut backslash_cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file(r"xl\styles.xml", opts).unwrap();
        let chunk = vec![b' '; 1024 * 1024];
        for _ in 0..17 {
            zip.write_all(&chunk).unwrap();
        }
        zip.finish().unwrap();
    }
    let bs_bytes = backslash_cursor.into_inner();
    std::fs::write(root.join("backslash_styles.xlsx"), &bs_bytes).unwrap();
    let bs_wp = WorkspacePath::from_bytes(b"backslash_styles.xlsx").unwrap();
    assert_eq!(
        dir.preview_permitted_spreadsheet(&bs_wp, &default_opts(), None, &cancel)
            .unwrap(),
        SpreadsheetCapture::Invalid {
            reason: SpreadsheetInvalidReason::UnsafeArchive,
            bytes: bs_bytes.len() as u64,
        }
    );
}

#[test]
fn streams_large_worksheet_over_64mib_with_dimension_early_stop() {
    let temp = tempfile::tempdir().unwrap();
    let (root, dir) = open_test_dir(&temp);
    let cancel = AtomicBool::new(false);

    // Build a valid workbook whose sheet1.xml exceeds 64 MiB uncompressed (previously rejected as
    // UnsafeArchive) with a <dimension> header declaring 100,000 rows so streaming stops as soon
    // as row 20,001 is reached instead of scanning the remaining ~80,000 rows.
    let mut sheet = String::with_capacity(2 * 1024 * 1024);
    sheet.push_str(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <dimension ref="A1:A100000"/>
  <sheetData>"#,
    );
    // Pad the first row's whitespace inside sheetData? No, use realistic rows up to 20,002 plus a
    // large trailing block of rows (~66 MiB uncompressed total, compresses to < 400 KiB on disk).
    let pad = " ".repeat(2048);
    for r in 1..=20_005_u32 {
        sheet.push_str(&format!(
            r#"<row r="{r}"><c r="A{r}" t="inlineStr"><is><t>Row {r}</t></is></c></row>"#
        ));
    }
    // Add ~65 MiB of valid XML comments after row 20,005 so uncompressed sheet1.xml > 66 MiB;
    // early-stop breaks at row 20,001 without even decompressing this trailing region!
    for _ in 0..33_000 {
        sheet.push_str("<!--");
        sheet.push_str(&pad);
        sheet.push_str("-->");
    }
    sheet.push_str("</sheetData></worksheet>");
    assert!(
        sheet.len() > 64 * 1024 * 1024,
        "test fixture sheet1.xml should exceed 64 MiB uncompressed"
    );

    let xlsx_bytes = build_xlsx(&[("Large", &sheet)], &[]);
    assert!(xlsx_bytes.len() < 2 * 1024 * 1024);
    std::fs::write(root.join("large_sheet.xlsx"), &xlsx_bytes).unwrap();
    let wp = WorkspacePath::from_bytes(b"large_sheet.xlsx").unwrap();

    let SpreadsheetCapture::Ready(preview) = dir
        .preview_permitted_spreadsheet(&wp, &default_opts(), None, &cancel)
        .unwrap()
    else {
        panic!("expected Ready preview for legitimate >64 MiB worksheet");
    };
    assert_eq!(preview.total_rows, MAX_SPREADSHEET_ROWS);
    assert!(preview.rows_truncated);
    assert_eq!(preview.omitted_rows, 80_000);
    assert_eq!(preview.rows[0], vec!["Row 1"]);
}
