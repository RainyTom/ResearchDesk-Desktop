use super::*;
use crate::{BlockKind, Glyph, Line};
use rd_core::{Rect10000, Revision};

fn block(text: &str, bounds: [u16; 4], kind: BlockKind) -> Block {
    let bounds = Rect10000(bounds);
    Block {
        id: Revision::of(text.as_bytes()),
        text: text.into(),
        lines: vec![Line {
            bounds,
            glyphs: vec![],
            text: text.into(),
        }],
        kind,
    }
}

fn page(blocks: Vec<Block>) -> PageLayout {
    PageLayout {
        sha: Revision::of(b"two-column study"),
        page: 7,
        blocks,
        obstacles: vec![],
    }
}

// Fixed proportional metrics keep line breaks independent of installed fonts.
fn advance(c: char, size: f32) -> f32 {
    match c {
        '\u{301}' => 0.0,
        ' ' => size / 4.0,
        _ if c.is_ascii() => size / 2.0,
        _ => size,
    }
}

fn check_geometry(sheets: &[Sheet]) {
    for sheet in sheets {
        assert_eq!(sheet.source_page, 7);
        let mut occupied = Vec::new();
        for line in &sheet.lines {
            let measured: f32 = line.text.chars().map(|c| advance(c, line.size)).sum();
            assert!((measured - line.width).abs() < 0.01);
            occupied.push((line.x, line.y, line.width, line.size));
        }
        for image in &sheet.images {
            occupied.push((image.x, image.y, image.width, image.height));
        }
        for (i, &(x, y, w, h)) in occupied.iter().enumerate() {
            assert!(x > 0.0 && y > 0.0 && x + w < WIDTH && y + h < HEIGHT);
            for &(u, v, a, b) in &occupied[..i] {
                assert!(x + w <= u || u + a <= x || y + h <= v || v + b <= y);
            }
        }
    }
}

#[test]
fn overflow_keeps_exact_graphemes_and_offsets_across_both_columns_and_sheets() {
    let input = page(vec![
        block("Left", [680, 910, 4500, 1700], BlockKind::Body),
        block("Right", [5200, 970, 9300, 1760], BlockKind::Body),
    ]);
    let target = "测试 e\u{301}vidence（算法），保持原来的字符位置。".repeat(350);
    let sheets = paginate(&input, 1.4, advance, |b| {
        (b.text == "Left").then_some(target.as_str())
    });
    assert!(sheets.len() > 2);
    assert!(sheets.iter().all(|s| s.columns == 2));
    assert!(sheets[0].lines.iter().any(|l| l.x > WIDTH / 2.0));
    let mut offset = 0;
    let mut fallback = 0;
    for line in sheets.iter().flat_map(|s| &s.lines) {
        if line.block == input.blocks[0].id {
            assert!(line.translated);
            assert_eq!(line.range.start, offset);
            assert_eq!(line.text, target[line.range.clone()]);
            assert!(!line.text.starts_with(['\u{301}', '，', '。', '）']));
            assert!(!line.text.ends_with('（'));
            offset = line.range.end;
        } else {
            assert_eq!(offset, target.len());
            assert!(!line.translated);
            assert_eq!(line.text, "Right");
            fallback += 1;
        }
    }
    assert_eq!(offset, target.len());
    assert_eq!(fallback, 1);
    check_geometry(&sheets);
}

#[test]
fn off_center_gutter_resets_below_spanning_title_abstract_and_graphic() {
    let mut title = block("Study", [1150, 360, 8850, 630], BlockKind::Body);
    title.lines[0].glyphs.push(Glyph {
        ch: 'S',
        bounds: Rect10000([1150, 360, 1300, 630]),
        baseline: 620,
        size_pt: 23.0,
    });
    let mut input = page(vec![
        title,
        block("Abstract", [810, 760, 9190, 1020], BlockKind::Body),
        block("First", [750, 1340, 3570, 2020], BlockKind::Body),
        block("Second", [4070, 1380, 9100, 2350], BlockKind::Body),
        block("Axis", [1300, 3500, 1800, 3600], BlockKind::Protected),
        block("Third", [820, 5310, 3650, 5500], BlockKind::Body),
        block("Fourth", [4120, 5210, 9220, 5700], BlockKind::Body),
        block("x=2", [1230, 6180, 1700, 6330], BlockKind::Protected),
        block("0.98", [7100, 6310, 7400, 6420], BlockKind::Protected),
    ]);
    let chart = Rect10000([710, 3100, 9270, 4900]);
    let table = Rect10000([4220, 6050, 9200, 7360]);
    input.obstacles = vec![chart, Rect10000([870, 3320, 9070, 4750]), table, table];
    let abstract_text = "摘".repeat(32);
    let sheets = paginate(&input, 1.5, advance, |b| {
        (b.text == "Abstract").then_some(abstract_text.as_str())
    });
    assert_eq!(sheets.len(), 1);
    let s = &sheets[0];
    assert_eq!(s.columns, 2);
    let lines = &s.lines;
    assert_eq!(
        lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
        [
            "Study",
            &abstract_text,
            "First",
            "Second",
            "Third",
            "Fourth"
        ]
    );
    assert!(lines[0].size > lines[2].size);
    assert!((lines[0].x + lines[0].width / 2.0 - WIDTH / 2.0).abs() < 0.01);
    assert!(lines[1].width > WIDTH / 2.0);
    for pair in [&lines[2..4], &lines[4..6]] {
        assert!(pair[0].x < WIDTH / 2.0 && pair[1].x > WIDTH / 2.0);
        assert_eq!(pair[0].y, pair[1].y);
    }
    assert_eq!(s.images.len(), 3);
    let wide = &s.images[0];
    assert_eq!(wide.source, chart);
    assert!(wide.width > WIDTH / 2.0);
    assert!(wide.y > lines[3].y && wide.y + wide.height <= lines[4].y);
    assert!((wide.height / wide.width - 1.5 * 1800.0 / 8560.0).abs() < 0.001);
    assert_eq!(s.images[1].source, Rect10000([1230, 6180, 1700, 6330]));
    assert!(s.images[1].x + s.images[1].width < WIDTH / 2.0);
    assert_eq!(s.images[2].source, table);
    assert!(s.images[2].x > WIDTH / 2.0);
    check_geometry(&sheets);
}

#[test]
fn single_column_keeps_hard_breaks_long_tokens_and_unframed_table_rows() {
    let input = page(vec![
        block("Start", [850, 530, 3900, 690], BlockKind::Body),
        block("Main", [850, 910, 9160, 1230], BlockKind::Body),
        block("A", [1240, 2620, 1770, 2720], BlockKind::Protected),
        block("B", [6910, 2620, 7260, 2720], BlockKind::Protected),
        block("1", [1240, 2790, 1590, 2890], BlockKind::Protected),
        block("2", [6910, 2790, 7100, 2890], BlockKind::Protected),
        block("End", [6100, 4130, 9160, 4250], BlockKind::Body),
    ]);
    let text = format!("首行\r\n\n次行\n{}", "W".repeat(350));
    let sheets = paginate(&input, 1.3, advance, |b| {
        (b.text == "Main").then_some(text.as_str())
    });
    assert_eq!(sheets.len(), 1);
    let s = &sheets[0];
    assert_eq!(s.columns, 1);
    assert_eq!(s.images.len(), 1);
    assert_eq!(s.images[0].source, Rect10000([1240, 2620, 7260, 2890]));
    assert_eq!(s.lines[1].range, 0..6);
    assert_eq!(s.lines[2].range, 9..15);
    assert!(s.lines[2].y - s.lines[1].y > s.lines[1].size * 2.0);
    let mut end = 16;
    for line in &s.lines[3..s.lines.len() - 1] {
        assert_eq!(line.range.start, end);
        assert_eq!(line.text, text[line.range.clone()]);
        end = line.range.end;
    }
    assert_eq!(end, text.len());
    assert!(s.lines.last().unwrap().y > s.images[0].y);
    check_geometry(&sheets);
}

#[test]
fn a_printed_folio_stays_out_of_the_body_but_a_numeric_table_stays_together() {
    let number = [8170, 9210, 8240, 9310];
    let mut input = page(vec![
        block("Left", [610, 900, 4800, 3200], BlockKind::Body),
        block("Right", [5210, 910, 9130, 3400], BlockKind::Body),
        block("7", number, BlockKind::Protected),
    ]);
    let sheets = paginate(&input, 1.4, advance, |_| None);
    let folio = &sheets[0].images[0];
    assert_eq!(folio.source, Rect10000(number));
    assert!(folio.y > BOTTOM && folio.y + folio.height < HEIGHT);
    assert_eq!(sheets[0].columns, 2);
    input
        .blocks
        .push(block("8", [7310, 9210, 7380, 9310], BlockKind::Protected));
    let table = paginate(&input, 1.4, advance, |_| None);
    assert!(table[0].images.iter().all(|f| f.y < BOTTOM));
    check_geometry(&table);
}

#[test]
fn staggered_text_and_figures_read_down_the_left_column_first() {
    let mut input = page(vec![
        block("Upper right", [5320, 950, 9230, 3150], BlockKind::Body),
        block("Lower left", [800, 4800, 4510, 7860], BlockKind::Body),
    ]);
    let upper = Rect10000([740, 900, 4670, 3360]);
    let lower = Rect10000([5260, 4680, 9260, 7640]);
    input.obstacles = vec![lower, upper];
    let sheets = paginate(&input, 1.4, advance, |_| None);
    assert_eq!(sheets.len(), 1);
    let s = &sheets[0];
    assert_eq!(s.columns, 2);
    assert_eq!(s.lines[0].text, "Lower left");
    assert_eq!(s.lines[1].text, "Upper right");
    assert_eq!(s.images[0].source, upper);
    assert_eq!(s.images[1].source, lower);
    assert!(s.images[0].x + s.images[0].width < WIDTH / 2.0);
    assert!(s.images[1].x > WIDTH / 2.0);
    assert!(s.lines[0].y >= s.images[0].y + s.images[0].height);
    assert!(s.lines[1].y + s.lines[1].size <= s.images[1].y);
    check_geometry(&sheets);
}

#[test]
fn separated_figure_panels_are_not_evidence_of_two_text_columns() {
    let mut input = page(vec![
        block("Title", [1100, 420, 8920, 660], BlockKind::Body),
        block("Discussion", [790, 4310, 9200, 7830], BlockKind::Body),
    ]);
    input.obstacles = vec![
        Rect10000([700, 1100, 4550, 3840]),
        Rect10000([5220, 1100, 9250, 3840]),
    ];
    let sheets = paginate(&input, 1.4, advance, |_| None);
    assert_eq!(sheets[0].columns, 1);
    assert_eq!(sheets[0].images.len(), 2);
    check_geometry(&sheets);
}

#[test]
fn a_left_table_and_an_aligned_right_equation_do_not_recapture_prose() {
    let prose = Rect10000([5300, 2460, 9180, 3000]);
    let equation = Rect10000([5950, 3050, 8010, 3150]);
    let input = page(vec![
        block("Left", [680, 790, 4530, 2100], BlockKind::Body),
        block("Right", [5300, 800, 9230, 2170], BlockKind::Body),
        block("In the next equation", prose.0, BlockKind::Body),
        block("A", [910, 2850, 1320, 2950], BlockKind::Protected),
        block("B", [3500, 2850, 4120, 2950], BlockKind::Protected),
        block("1", [910, 3050, 1250, 3150], BlockKind::Protected),
        block("2", [3500, 3050, 4060, 3150], BlockKind::Protected),
        block("x = 1", equation.0, BlockKind::Protected),
    ]);
    let sheets = paginate(&input, 1.4, advance, |_| None);
    let s = &sheets[0];
    assert_eq!(s.columns, 2);
    assert!(s.lines.iter().any(|l| l.text == "In the next equation"));
    assert!(s.images.iter().all(|p| !crate::intersects(p.source, prose)));
    assert_eq!(s.images.len(), 2);
    assert_eq!(s.images[0].source, Rect10000([910, 2850, 4120, 3150]));
    assert_eq!(s.images[1].source, equation);
    assert!(s.images[1].x > WIDTH / 2.0);
    check_geometry(&sheets);
}

#[test]
fn a_split_byline_does_not_make_full_width_prose_two_columns() {
    let input = page(vec![
        block("Author A", [1400, 680, 3200, 800], BlockKind::Body),
        block("Author B", [6300, 680, 8400, 800], BlockKind::Body),
        block("Prose", [770, 1300, 9250, 6900], BlockKind::Body),
    ]);
    let sheets = paginate(&input, 1.4, advance, |_| None);
    assert_eq!(sheets[0].columns, 1);
}

#[test]
fn a_column_figure_can_be_wider_than_its_ragged_text() {
    let mut input = page(vec![
        block("Left", [710, 800, 3350, 1760], BlockKind::Body),
        block("Right", [5250, 920, 9210, 4600], BlockKind::Body),
    ]);
    input.obstacles.push(Rect10000([710, 1940, 4640, 3860]));
    let sheets = paginate(&input, 1.4, advance, |_| None);
    let figure = &sheets[0].images[0];
    assert!(figure.x + figure.width < WIDTH / 2.0);
    check_geometry(&sheets);
}

#[test]
fn isolated_large_heading_and_unframed_table_span_the_gutter() {
    let input = page(vec![
        block("A study", [680, 370, 2750, 590], BlockKind::Body),
        block("Left", [690, 840, 4600, 1650], BlockKind::Body),
        block("Right", [5210, 870, 9200, 1760], BlockKind::Body),
        block("Scheme", [780, 1950, 1690, 2050], BlockKind::Protected),
        block("Hits", [3700, 1950, 4200, 2050], BlockKind::Protected),
        block("Score", [7850, 1950, 8610, 2050], BlockKind::Protected),
        block("Keep", [1080, 2780, 3910, 3050], BlockKind::Original),
    ]);
    let sheets = paginate(&input, 1.3, advance, |_| Some("译文"));
    let sheet = &sheets[0];
    assert_eq!(sheet.columns, 2);
    assert_eq!(sheet.lines.len(), 3);
    assert!(sheet.lines[0].y < sheet.lines[2].y);
    assert_eq!(sheet.lines[1].y, sheet.lines[2].y);
    assert_eq!(sheet.images.len(), 2);
    assert_eq!(sheet.images[0].source, Rect10000([780, 1950, 8610, 2050]));
    assert_eq!(sheet.images[1].source, Rect10000([1080, 2780, 3910, 3050]));
    check_geometry(&sheets);
}

#[test]
fn empty_and_tall_scanned_pages_are_not_lost_or_clipped() {
    let mut scan = page(vec![]);
    let empty = paginate(&scan, 1.5, advance, |_| None);
    assert_eq!(empty.len(), 1);
    assert_eq!(empty[0].source_page, scan.page);
    scan.obstacles.push(Rect10000([0, 0, 10000, 10000]));
    let sheets = paginate(&scan, 2.5, advance, |_| None);
    assert_eq!(sheets.len(), 1);
    let image = &sheets[0].images[0];
    assert_eq!(image.source, scan.obstacles[0]);
    assert!((image.height / image.width - 2.5).abs() < 0.001);
    check_geometry(&sheets);
}
