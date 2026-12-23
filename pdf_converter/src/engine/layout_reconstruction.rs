//! Conservative reconstruction of paragraphs and columns from positioned PDF text lines.
//!
//! The current PDF extractor provides line-origin anchors and font heights,
//! not glyph widths. This module therefore uses only vertical baselines and
//! left-edge alignment. It never estimates text widths or table cell geometry.

use crate::engine::document_model::{
    ColumnRegion, CoordinateSpace, LayoutRect, PageLayoutModel, TextBlock, TextBlockKind,
    TextOrigin, TextSpan, TextStyle,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LayoutReconstructionSummary {
    pub positioned_lines: usize,
    pub paragraphs_created: usize,
    pub columns_detected: usize,
    pub lines_grouped: usize,
}

/// Rebuilds positioned PDF text lines into conservative paragraph blocks.
///
/// Column detection is enabled only when at least two recurring left-edge
/// groups contain multiple lines and are separated by a meaningful horizontal
/// gap. Otherwise, the page is treated as a single text flow.
pub fn reconstruct_positioned_pdf_layout(
    page: &mut PageLayoutModel,
) -> LayoutReconstructionSummary {
    let mut summary = LayoutReconstructionSummary::default();
    let mut positioned = page
        .text_blocks
        .iter()
        .filter(|block| {
            block.origin == TextOrigin::PdfTextLayer
                && block.bounds.is_some_and(|bounds| {
                    bounds.coordinate_space == CoordinateSpace::PdfPoints
                        && bounds.x.is_finite()
                        && bounds.y.is_finite()
                        && bounds.height.is_finite()
                        && bounds.height > 0.0
                })
        })
        .cloned()
        .collect::<Vec<_>>();

    summary.positioned_lines = positioned.len();
    if positioned.len() < 2 {
        return summary;
    }

    let mut heights = positioned
        .iter()
        .filter_map(|block| block.bounds.map(|bounds| bounds.height))
        .collect::<Vec<_>>();
    heights.sort_by(f64::total_cmp);
    let median_height = heights[heights.len() / 2].max(1.0);
    let alignment_tolerance = (median_height * 2.0).max(18.0);
    let column_gap = (median_height * 4.0).max(42.0);

    // Cluster recurring left edges. A cluster is a column candidate only when
    // it contains at least two lines; one-off indents do not create columns.
    positioned.sort_by(|a, b| {
        a.bounds.unwrap().x.total_cmp(&b.bounds.unwrap().x)
            .then_with(|| b.bounds.unwrap().y.total_cmp(&a.bounds.unwrap().y))
    });
    let mut clusters: Vec<Vec<TextBlock>> = Vec::new();
    let mut cluster_anchors: Vec<f64> = Vec::new();
    for block in positioned {
        let x = block.bounds.unwrap().x;
        if let Some(index) = cluster_anchors
            .iter()
            .position(|anchor| (x - *anchor).abs() <= alignment_tolerance)
        {
            let count = clusters[index].len() as f64;
            cluster_anchors[index] = (cluster_anchors[index] * count + x) / (count + 1.0);
            clusters[index].push(block);
        } else {
            cluster_anchors.push(x);
            clusters.push(vec![block]);
        }
    }

    let mut recurring = clusters
        .into_iter()
        .filter(|cluster| cluster.len() >= 2)
        .collect::<Vec<_>>();
    recurring.sort_by(|a, b| {
        a[0].bounds.unwrap().x.total_cmp(&b[0].bounds.unwrap().x)
    });

    let use_columns = recurring.len() >= 2
        && recurring.windows(2).all(|pair| {
            let left_edge = pair[0]
                .iter()
                .map(|block| block.bounds.unwrap().x)
                .fold(f64::NEG_INFINITY, f64::max);
            let right_edge = pair[1]
                .iter()
                .map(|block| block.bounds.unwrap().x)
                .fold(f64::INFINITY, f64::min);
            right_edge - left_edge >= column_gap
        });

    if !use_columns {
        recurring = vec![recurring.into_iter().flatten().collect()];
    }
    if recurring.is_empty() {
        return summary;
    }

    // Keep non-positioned blocks (including OCR recovery blocks) untouched.
    // This pass only reconstructs the positioned selectable-PDF text subset.
    let positioned_ids = recurring
        .iter()
        .flatten()
        .map(|block| block.block_id)
        .collect::<std::collections::HashSet<_>>();
    let mut untouched = page
        .text_blocks
        .iter()
        .filter(|block| !positioned_ids.contains(&block.block_id))
        .cloned()
        .collect::<Vec<_>>();

    let mut reconstructed = Vec::new();
    let mut column_regions = Vec::new();
    let mut glyph_line_block_ids = page.glyph_line_block_ids.clone();
    for (column_index, mut column) in recurring.into_iter().enumerate() {
        column.sort_by(|a, b| {
            let a_bounds = a.bounds.unwrap();
            let b_bounds = b.bounds.unwrap();
            (b_bounds.y + b_bounds.height)
                .total_cmp(&(a_bounds.y + a_bounds.height))
                .then_with(|| a_bounds.x.total_cmp(&b_bounds.x))
        });

        let mut paragraph_lines: Vec<TextBlock> = Vec::new();
        for line in column {
            let should_join = paragraph_lines.last().is_some_and(|previous| {
                let previous_bounds = previous.bounds.unwrap();
                let line_bounds = line.bounds.unwrap();
                let previous_baseline = previous_bounds.y + previous_bounds.height;
                let line_baseline = line_bounds.y + line_bounds.height;
                let baseline_gap = previous_baseline - line_baseline;
                let font_height = previous_bounds.height.max(line_bounds.height);
                let x_delta = (line_bounds.x - previous_bounds.x).abs();
                let smaller_height = previous_bounds.height.min(line_bounds.height);
                baseline_gap >= 0.0
                    && font_height <= smaller_height * 1.2
                    && baseline_gap <= (font_height * 2.25).max(22.0)
                    && x_delta <= (font_height * 2.5).max(24.0)
            });

            if !should_join && !paragraph_lines.is_empty() {
                record_glyph_line_mapping(&paragraph_lines, &mut glyph_line_block_ids);
                let block = build_paragraph(
                    std::mem::take(&mut paragraph_lines),
                    use_columns.then_some(column_index),
                );
                reconstructed.push(block);
                summary.paragraphs_created += 1;
            }
            paragraph_lines.push(line);
        }

        if !paragraph_lines.is_empty() {
            record_glyph_line_mapping(&paragraph_lines, &mut glyph_line_block_ids);
            reconstructed.push(build_paragraph(
                paragraph_lines,
                use_columns.then_some(column_index),
            ));
            summary.paragraphs_created += 1;
        }

        if use_columns {
            let column_blocks = reconstructed
                .iter()
                .filter(|block| block.column_index == Some(column_index as u16))
                .filter_map(|block| block.bounds);
            let region = column_blocks.fold(None, |current: Option<LayoutRect>, bounds| {
                Some(current.map_or(bounds, |rect| rect.union(bounds).unwrap_or(rect)))
            });
            if let Some(bounds) = region {
                column_regions.push(ColumnRegion {
                    column_index: u16::try_from(column_index).unwrap_or(u16::MAX),
                    bounds,
                    reading_order: u32::try_from(column_index).unwrap_or(u32::MAX),
                });
            }
        }
    }

    summary.columns_detected = if use_columns { column_regions.len() } else { 0 };
    summary.lines_grouped = summary.positioned_lines.saturating_sub(summary.paragraphs_created);

    // PDF text flows are ordered column-by-column. Unpositioned blocks remain
    // in their previous relative order and are placed after reconstructed
    // positioned text only when they were already part of the original model.
    reconstructed.append(&mut untouched);
    for (index, block) in reconstructed.iter_mut().enumerate() {
        block.reading_order = u32::try_from(index).unwrap_or(u32::MAX);
    }
    page.text_blocks = reconstructed;
    page.columns = column_regions;
    page.glyph_line_block_ids = glyph_line_block_ids;
    summary
}

fn record_glyph_line_mapping(lines: &[TextBlock], mapping: &mut [u64]) {
    let Some(paragraph_block_id) = lines.first().map(|line| line.block_id) else {
        return;
    };
    for line in lines {
        if let Some(target) = mapping.get_mut(line.reading_order as usize) {
            *target = paragraph_block_id;
        }
    }
}

fn build_paragraph(lines: Vec<TextBlock>, column_index: Option<usize>) -> TextBlock {
    let first = &lines[0];
    let mut spans = Vec::new();
    let mut bounds = first.bounds;
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            spans.push(TextSpan {
                text: " ".to_string(),
                style: TextStyle::default(),
            });
        }
        spans.extend(line.spans.iter().cloned());
        bounds = match (bounds, line.bounds) {
            (Some(current), Some(next)) => current.union(next),
            (None, next) => next,
            (current, None) => current,
        };
    }

    TextBlock {
        block_id: first.block_id,
        kind: TextBlockKind::Paragraph,
        origin: TextOrigin::PdfTextLayer,
        spans,
        bounds,
        reading_order: first.reading_order,
        column_index: column_index.map(|index| u16::try_from(index).unwrap_or(u16::MAX)),
        confidence: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::pdf_reader::{PageContentKind, PageGeometry};

    fn line(id: u64, text: &str, x: f64, baseline: f64) -> TextBlock {
        TextBlock {
            block_id: id,
            kind: TextBlockKind::Unknown,
            origin: TextOrigin::PdfTextLayer,
            spans: vec![TextSpan {
                text: text.into(),
                style: TextStyle {
                    font_size_points: Some(10.0),
                    ..TextStyle::default()
                },
            }],
            bounds: Some(LayoutRect {
                x,
                y: baseline - 10.0,
                width: 0.0,
                height: 10.0,
                coordinate_space: CoordinateSpace::PdfPoints,
            }),
            reading_order: id.saturating_sub(1) as u32,
            column_index: None,
            confidence: None,
        }
    }

    fn page(lines: Vec<TextBlock>) -> PageLayoutModel {
        let mut page = PageLayoutModel::from_extracted_page(
            crate::engine::pdf_reader::ExtractedPage {
                page_number: 1,
                content_kind: PageContentKind::DigitalText,
                extracted_text: None,
                positioned_text: None,
                geometry: PageGeometry {
                    media_box: Some([0.0, 0.0, 612.0, 792.0]),
                    crop_box: Some([0.0, 0.0, 612.0, 792.0]),
                    rotation_degrees: Some(0),
                },
                images: Vec::new(),
                warnings: Vec::new(),
            },
        );
        page.text_blocks = lines;
        page
    }

    #[test]
    fn groups_close_lines_into_one_editable_paragraph() {
        let mut page = page(vec![
            line(1, "A paragraph starts here", 72.0, 720.0),
            line(2, "and continues on the next line.", 72.0, 707.0),
            line(3, "A separate paragraph.", 72.0, 670.0),
        ]);
        page.glyph_line_block_ids = vec![1, 2, 3];

        let summary = reconstruct_positioned_pdf_layout(&mut page);
        assert_eq!(summary.positioned_lines, 3);
        assert_eq!(summary.paragraphs_created, 2);
        assert_eq!(page.text_blocks.len(), 2);
        assert_eq!(
            page.text_blocks[0].plain_text(),
            "A paragraph starts here and continues on the next line."
        );
        assert_eq!(page.text_blocks[0].kind, TextBlockKind::Paragraph);
        assert_eq!(page.text_blocks[1].plain_text(), "A separate paragraph.");
        assert_eq!(page.glyph_line_block_ids, vec![1, 1, 3]);
    }

    #[test]
    fn detects_two_recurring_columns_and_orders_each_top_to_bottom() {
        let mut page = page(vec![
            line(1, "Left first", 72.0, 720.0),
            line(2, "Right first", 330.0, 720.0),
            line(3, "Left second", 72.0, 706.0),
            line(4, "Right second", 330.0, 706.0),
        ]);

        let summary = reconstruct_positioned_pdf_layout(&mut page);
        assert_eq!(summary.columns_detected, 2);
        assert_eq!(page.columns.len(), 2);
        assert_eq!(page.text_blocks[0].plain_text(), "Left first Left second");
        assert_eq!(page.text_blocks[1].plain_text(), "Right first Right second");
        assert_eq!(page.text_blocks[0].column_index, Some(0));
        assert_eq!(page.text_blocks[1].column_index, Some(1));
    }

    #[test]
    fn leaves_single_flow_as_one_column_when_only_one_anchor_cluster_exists() {
        let mut page = page(vec![
            line(1, "First line", 72.0, 720.0),
            line(2, "Second line", 78.0, 700.0),
            line(3, "Third line", 72.0, 680.0),
        ]);

        let summary = reconstruct_positioned_pdf_layout(&mut page);
        assert_eq!(summary.columns_detected, 0);
        assert!(page.columns.is_empty());
        assert_eq!(page.text_blocks.len(), 1);
        assert_eq!(page.text_blocks[0].column_index, None);
        assert_eq!(
            page.text_blocks[0].plain_text(),
            "First line Second line Third line"
        );
    }
}
