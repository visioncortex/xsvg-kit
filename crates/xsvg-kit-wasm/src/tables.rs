//! Table structure verbs — the rows and columns of an `<x:table>`
//! (docs/Text.md §4). Cells already edit as run leaves; these verbs change
//! the GRID: insert or delete a row (a fresh `<x:tr>` of empty, enterable
//! cells, one per cell of its neighbour) or a column (one cell per row plus
//! the matching `cols` token). Shaped by the xsvg table vocabulary
//! (`x:table` > `x:tr` > `x:td`/`x:th`; `cols` = whitespace-separated widths,
//! xsvg §6.15) but pure over `Txn` — unit-tested natively below.

use xsvg_dom::{Dom, NodeId, RawName};
use xsvg_edit::{EditError, Pos, Txn};

fn local_name(dom: &Dom, id: NodeId) -> Option<String> {
    dom.name_of(id).map(|n| n.local)
}

pub fn is_cell(dom: &Dom, id: NodeId) -> bool {
    matches!(local_name(dom, id).as_deref(), Some("td") | Some("th"))
}

pub fn is_row(dom: &Dom, id: NodeId) -> bool {
    local_name(dom, id).as_deref() == Some("tr")
}

fn is_header(dom: &Dom, id: NodeId) -> bool {
    local_name(dom, id).as_deref() == Some("th")
}

/// The row's cells in column order (element children named td/th).
pub fn cells_of(dom: &Dom, row: NodeId) -> Vec<NodeId> {
    dom.children(row)
        .into_iter()
        .filter(|c| is_cell(dom, *c))
        .collect()
}

/// The table's rows in order (element children named tr).
pub fn rows_of(dom: &Dom, table: NodeId) -> Vec<NodeId> {
    dom.children(table)
        .into_iter()
        .filter(|c| is_row(dom, *c))
        .collect()
}

/// A cell's grid position: `(table, row, row_index, col_index)`. `None` when
/// `cell` is not a td/th inside a tr inside an element.
pub fn cell_position(dom: &Dom, cell: NodeId) -> Option<(NodeId, NodeId, usize, usize)> {
    if !is_cell(dom, cell) {
        return None;
    }
    let row = dom.parent_of(cell).filter(|r| is_row(dom, *r))?;
    let table = dom.parent_of(row).filter(|t| dom.is_element(*t))?;
    let col = cells_of(dom, row).iter().position(|c| *c == cell)?;
    let ri = rows_of(dom, table).iter().position(|r| *r == row)?;
    Some((table, row, ri, col))
}

/// An empty cell placed at `pos` in `row`: a real (empty) text node keeps it
/// enterable — the structural mark every empty text leaf carries
/// (docs/Text.md §7). The cell joins the tree before its text does: a node
/// is a container only once it is inserted.
fn new_cell(tx: &mut Txn, row: NodeId, pos: Pos, header: bool) -> Result<NodeId, EditError> {
    let cell = tx.create_element(if header { "x:th" } else { "x:td" })?;
    tx.insert(cell, row, pos)?;
    let t = tx.create_text("")?;
    tx.insert(t, cell, Pos::First)?;
    Ok(cell)
}

fn cols_tokens(dom: &Dom, table: NodeId) -> Vec<String> {
    dom.attr(table, &RawName::local("cols"))
        .map(|v| v.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default()
}

fn set_cols(tx: &mut Txn, table: NodeId, tokens: &[String]) -> Result<(), EditError> {
    let joined = tokens.join(" ");
    tx.set_attr(
        table,
        "cols",
        (!joined.is_empty()).then_some(joined.as_str()),
    )
}

/// Insert an empty body row before or after `row`, with one `<x:td>` per
/// cell of `row` (at least one). The cells are plain: a column's or a row's
/// look lives on `<x:col>` / `<x:tr>` upstream (§6.15), so a new row keeps
/// it with nothing copied. Returns the new cells in column order so chrome
/// can move the caret into the first.
pub fn insert_table_row(tx: &mut Txn, row: NodeId, after: bool) -> Result<Vec<NodeId>, EditError> {
    if !is_row(tx.dom(), row) {
        return Err(EditError::NotAnElement(row));
    }
    let table = tx
        .dom()
        .parent_of(row)
        .filter(|t| tx.dom().is_element(*t))
        .ok_or(EditError::RootProtected(row))?;
    let n = cells_of(tx.dom(), row).len().max(1);
    let tr = tx.create_element("x:tr")?;
    tx.insert(
        tr,
        table,
        if after {
            Pos::After(row)
        } else {
            Pos::Before(row)
        },
    )?;
    let mut created = Vec::with_capacity(n);
    for _ in 0..n {
        created.push(new_cell(tx, tr, Pos::Last, false)?);
    }
    Ok(created)
}

/// When every column is a fixed length (a divider drag froze them), fit
/// them to the table's numeric `width` after a column came or went: the
/// table keeps its size and the columns share it (Slides). Flex columns
/// absorb by upstream's rule and need nothing; no `width` means no fit.
fn refit_fixed_cols(tx: &mut Txn, table: NodeId) -> Result<(), EditError> {
    let tokens = cols_tokens(tx.dom(), table);
    if tokens.is_empty() {
        return Ok(());
    }
    let fixed: Option<Vec<f64>> = tokens
        .iter()
        .map(|t| (!t.ends_with('*')).then(|| t.parse::<f64>().ok()).flatten())
        .collect();
    let Some(fixed) = fixed else {
        return Ok(());
    };
    let Some(width) = tx
        .dom()
        .attr(table, &RawName::local("width"))
        .and_then(|w| w.parse::<f64>().ok())
        .filter(|w| *w > 0.0)
    else {
        return Ok(());
    };
    let sum: f64 = fixed.iter().sum();
    if sum <= 0.0 || (sum - width).abs() < 1e-6 {
        return Ok(());
    }
    let scaled: Vec<String> = fixed
        .iter()
        .map(|w| {
            let v = (w * width / sum * 1000.0).round() / 1000.0;
            if v.fract() == 0.0 {
                format!("{}", v as i64)
            } else {
                format!("{v}")
            }
        })
        .collect();
    set_cols(tx, table, &scaled)
}

/// The table's `<x:col>` style elements, in order (upstream §6.15).
fn col_styles(dom: &Dom, table: NodeId) -> Vec<NodeId> {
    dom.children(table)
        .into_iter()
        .filter(|c| {
            dom.name_of(*c)
                .is_some_and(|n| n.prefix.as_deref() == Some("x") && n.local == "col")
        })
        .collect()
}

/// Remove `row` (its cells with it). The table keeps its `cols`; a table
/// left with no rows degrades upstream to a marker comment, never an error.
pub fn delete_table_row(tx: &mut Txn, row: NodeId) -> Result<(), EditError> {
    if !is_row(tx.dom(), row) {
        return Err(EditError::NotAnElement(row));
    }
    tx.remove(row)
}

/// Insert a column at index `at` (clamped to the row's cell count): every
/// row gets one empty cell there — a header cell in an all-header row — and
/// an authored `cols` list gains a token copied from the neighbouring column
/// (the one before `at`, or the first when inserting at 0), so a flex column
/// stays flex and a fixed one repeats its width; even columns (no `cols`)
/// stay even. Returns the new cells in row order.
pub fn insert_table_column(
    tx: &mut Txn,
    table: NodeId,
    at: usize,
) -> Result<Vec<NodeId>, EditError> {
    if !tx.dom().is_element(table) {
        return Err(EditError::NotAnElement(table));
    }
    let mut created = Vec::new();
    for row in rows_of(tx.dom(), table) {
        let cells = cells_of(tx.dom(), row);
        let header = !cells.is_empty() && cells.iter().all(|c| is_header(tx.dom(), *c));
        let pos = match cells.get(at) {
            Some(next) => Pos::Before(*next),
            None => match cells.last() {
                Some(last) => Pos::After(*last),
                None => Pos::Last,
            },
        };
        created.push(new_cell(tx, row, pos, header)?);
    }
    let mut tokens = cols_tokens(tx.dom(), table);
    if !tokens.is_empty() {
        let i = at.min(tokens.len());
        let copy = tokens[i.saturating_sub(1).min(tokens.len() - 1)].clone();
        tokens.insert(i, copy);
        set_cols(tx, table, &tokens)?;
    }
    // column styles stay in step: a blank <x:col/> at the index, so the
    // columns after it keep theirs
    let cols = col_styles(tx.dom(), table);
    if !cols.is_empty() {
        let col = tx.create_element("x:col")?;
        let pos = match cols.get(at) {
            Some(next) => Pos::Before(*next),
            None => Pos::After(*cols.last().unwrap()),
        };
        tx.insert(col, table, pos)?;
    }
    refit_fixed_cols(tx, table)?;
    Ok(created)
}

/// Delete column `at`: every row loses its cell at that index (rows without
/// one are untouched) and an authored `cols` list drops the matching token.
pub fn delete_table_column(tx: &mut Txn, table: NodeId, at: usize) -> Result<(), EditError> {
    if !tx.dom().is_element(table) {
        return Err(EditError::NotAnElement(table));
    }
    for row in rows_of(tx.dom(), table) {
        if let Some(cell) = cells_of(tx.dom(), row).get(at).copied() {
            tx.remove(cell)?;
        }
    }
    let mut tokens = cols_tokens(tx.dom(), table);
    if at < tokens.len() {
        tokens.remove(at);
        set_cols(tx, table, &tokens)?;
    }
    if let Some(col) = col_styles(tx.dom(), table).get(at).copied() {
        tx.remove(col)?; // its column style goes with it
    }
    refit_fixed_cols(tx, table)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use xsvg_dom::{serialize, WhitespaceMode, DOC_NODE};
    use xsvg_edit::{import_xml, SiteClock};

    const NS: &str =
        r#"xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org""#;

    fn setup(body: &str) -> (xsvg_dom::Dom, SiteClock, NodeId) {
        let mut clock = SiteClock::new(7);
        let (dom, _) = import_xml(&format!("<svg {NS}>{body}</svg>"), &mut clock).unwrap();
        let root = dom.children(DOC_NODE)[0];
        let table = dom.children(root)[0];
        (dom, clock, table)
    }

    fn xml(dom: &xsvg_dom::Dom) -> String {
        serialize(dom, WhitespaceMode::Verbatim).text
    }

    const GRID: &str = r#"<x:table cols="100 * 2*"><x:tr><x:th>A</x:th><x:th>B</x:th><x:th>C</x:th></x:tr><x:tr><x:td>a</x:td><x:td>b</x:td><x:td>c</x:td></x:tr></x:table>"#;

    #[test]
    fn cell_position_reads_the_grid() {
        let (dom, _, table) = setup(GRID);
        let rows = rows_of(&dom, table);
        let b = cells_of(&dom, rows[1])[1];
        assert_eq!(cell_position(&dom, b), Some((table, rows[1], 1, 1)));
        assert_eq!(cell_position(&dom, table), None, "a table is not a cell");
    }

    #[test]
    fn insert_row_after_makes_enterable_body_cells() {
        let (mut dom, mut clock, table) = setup(GRID);
        let header = rows_of(&dom, table)[0];
        let (created, _) = Txn::execute(&mut dom, &mut clock, |tx| {
            insert_table_row(tx, header, true)
        })
        .unwrap();
        assert_eq!(created.len(), 3, "one cell per cell of the neighbour");
        assert!(created
            .iter()
            .all(|c| dom.children(*c).iter().any(|k| dom.is_text(*k))));
        let out = xml(&dom);
        assert!(
            out.contains(
                "</x:tr><x:tr><x:td></x:td><x:td></x:td><x:td></x:td></x:tr><x:tr><x:td>a</x:td>"
            ),
            "a body row lands right after the header: {out}"
        );
    }

    #[test]
    fn fixed_columns_refit_the_table_width_on_insert_and_delete() {
        // all fixed (as after a divider drag), width 300: a new column copies
        // its neighbour, then the four refit to 300; deleting one refits again
        let (mut dom, mut clock, table) = setup(
            r##"<x:table width="300" cols="100 100 100"><x:tr><x:td>a</x:td><x:td>b</x:td><x:td>c</x:td></x:tr></x:table>"##,
        );
        Txn::execute(&mut dom, &mut clock, |tx| insert_table_column(tx, table, 3)).unwrap();
        let out = xml(&dom);
        assert!(
            out.contains(r#"cols="75 75 75 75""#) && out.contains(r#"width="300""#),
            "four columns share 300: {out}"
        );
        Txn::execute(&mut dom, &mut clock, |tx| delete_table_column(tx, table, 0)).unwrap();
        let out = xml(&dom);
        assert!(
            out.contains(r#"cols="100 100 100""#),
            "three again share 300: {out}"
        );
        // a flex column absorbs by itself: nothing to refit
        let (mut dom, mut clock, table) = setup(
            r##"<x:table width="300" cols="100 *"><x:tr><x:td>a</x:td><x:td>b</x:td></x:tr></x:table>"##,
        );
        Txn::execute(&mut dom, &mut clock, |tx| insert_table_column(tx, table, 2)).unwrap();
        assert!(xml(&dom).contains(r#"cols="100 * *""#), "{}", xml(&dom));
    }

    #[test]
    fn column_styles_stay_in_step_with_insert_and_delete_column() {
        let styled = r##"<x:table cols="100 *"><x:col font-weight="600"/><x:col align="end"/><x:tr><x:td>a</x:td><x:td>b</x:td></x:tr></x:table>"##;
        let (mut dom, mut clock, table) = setup(styled);
        Txn::execute(&mut dom, &mut clock, |tx| insert_table_column(tx, table, 1)).unwrap();
        let out = xml(&dom);
        assert!(
            out.contains(r##"<x:col font-weight="600"/><x:col/><x:col align="end"/>"##),
            "a blank <x:col/> at the index keeps the later columns' styles: {out}"
        );
        Txn::execute(&mut dom, &mut clock, |tx| delete_table_column(tx, table, 0)).unwrap();
        let out = xml(&dom);
        assert!(
            out.contains(r##"<x:col/><x:col align="end"/>"##) && !out.contains("font-weight"),
            "the deleted column's style goes with it: {out}"
        );
        // a new row is plain: the look is the columns'
        let row = rows_of(&dom, table)[0];
        Txn::execute(&mut dom, &mut clock, |tx| insert_table_row(tx, row, true)).unwrap();
        assert!(
            xml(&dom).contains("<x:tr><x:td></x:td><x:td></x:td></x:tr>"),
            "{}",
            xml(&dom)
        );
    }

    #[test]
    fn insert_row_before_and_delete_row() {
        let (mut dom, mut clock, table) = setup(GRID);
        let body = rows_of(&dom, table)[1];
        Txn::execute(&mut dom, &mut clock, |tx| insert_table_row(tx, body, false)).unwrap();
        assert_eq!(rows_of(&dom, table).len(), 3);
        let out = xml(&dom);
        assert!(
            out.contains(
                "</x:tr><x:tr><x:td></x:td><x:td></x:td><x:td></x:td></x:tr><x:tr><x:td>a"
            ),
            "{out}"
        );
        let fresh = rows_of(&dom, table)[1];
        Txn::execute(&mut dom, &mut clock, |tx| delete_table_row(tx, fresh)).unwrap();
        assert_eq!(rows_of(&dom, table).len(), 2);
        assert!(
            !xml(&dom).contains("<x:td></x:td>"),
            "the empty row is gone: {}",
            xml(&dom)
        );
    }

    #[test]
    fn insert_column_copies_the_neighbour_token_and_keeps_header_kind() {
        let (mut dom, mut clock, table) = setup(GRID);
        let (created, _) =
            Txn::execute(&mut dom, &mut clock, |tx| insert_table_column(tx, table, 1)).unwrap();
        assert_eq!(created.len(), 2, "one cell per row");
        let out = xml(&dom);
        assert!(
            out.contains(r#"cols="100 100 * 2*""#),
            "the new token copies column 0: {out}"
        );
        assert!(
            out.contains("<x:th>A</x:th><x:th></x:th><x:th>B</x:th>"),
            "header row gets a th: {out}"
        );
        assert!(
            out.contains("<x:td>a</x:td><x:td></x:td><x:td>b</x:td>"),
            "body row gets a td: {out}"
        );
    }

    #[test]
    fn insert_column_at_the_end_and_at_zero() {
        let (mut dom, mut clock, table) = setup(GRID);
        Txn::execute(&mut dom, &mut clock, |tx| {
            insert_table_column(tx, table, 99)
        })
        .unwrap();
        let out = xml(&dom);
        assert!(
            out.contains(r#"cols="100 * 2* 2*""#),
            "past the end appends, copying the last: {out}"
        );
        assert!(out.contains("<x:td>c</x:td><x:td></x:td></x:tr>"), "{out}");
        Txn::execute(&mut dom, &mut clock, |tx| insert_table_column(tx, table, 0)).unwrap();
        let out = xml(&dom);
        assert!(
            out.contains(r#"cols="100 100 * 2* 2*""#),
            "at 0 copies the first: {out}"
        );
        assert!(out.contains("<x:tr><x:th></x:th><x:th>A</x:th>"), "{out}");
    }

    #[test]
    fn delete_column_drops_cells_and_the_token() {
        let (mut dom, mut clock, table) = setup(GRID);
        Txn::execute(&mut dom, &mut clock, |tx| delete_table_column(tx, table, 1)).unwrap();
        let out = xml(&dom);
        assert!(out.contains(r#"cols="100 2*""#), "{out}");
        assert!(
            out.contains("<x:th>A</x:th><x:th>C</x:th>")
                && out.contains("<x:td>a</x:td><x:td>c</x:td>"),
            "{out}"
        );
    }

    #[test]
    fn even_columns_stay_even_without_a_cols_list() {
        let (mut dom, mut clock, table) =
            setup(r#"<x:table><x:tr><x:td>a</x:td><x:td>b</x:td></x:tr></x:table>"#);
        Txn::execute(&mut dom, &mut clock, |tx| insert_table_column(tx, table, 1)).unwrap();
        Txn::execute(&mut dom, &mut clock, |tx| delete_table_column(tx, table, 0)).unwrap();
        let out = xml(&dom);
        assert!(!out.contains("cols="), "no cols list is ever minted: {out}");
        assert!(
            out.contains("<x:tr><x:td></x:td><x:td>b</x:td></x:tr>"),
            "{out}"
        );
    }

    #[test]
    fn degenerate_targets_are_typed_errors() {
        let (mut dom, mut clock, table) = setup(GRID);
        let cell = cells_of(&dom, rows_of(&dom, table)[0])[0];
        assert!(Txn::execute(&mut dom, &mut clock, |tx| insert_table_row(tx, cell, true)).is_err());
        assert!(Txn::execute(&mut dom, &mut clock, |tx| delete_table_row(tx, table)).is_err());
        assert!(
            xml(&dom).contains(GRID),
            "failed transactions leave the table untouched"
        );
    }
}
