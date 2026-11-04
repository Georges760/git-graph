//! Draws one row of the commit graph as terminal cells.
//!
//! Each commit takes one terminal row and each graph column two cells (the
//! line, then a gap). A segment that changes column turns in the row where the
//! layout locks its transition (see [`Segment::locked_first`]): the upper row
//! or the lower one. Each cell collects the directions its lines leave through
//! and becomes the matching box-drawing character.

use std::rc::Rc;

use blit::{Atom, AtomCx, Constraints, PhysicalRect, Size};
use blit_tui::{
    TuiContext,
    cell::{Cell, CellStyle},
    color::Color,
};

use crate::graph::{Graph, Segment};

const UP: u8 = 1;
const DOWN: u8 = 2;
const LEFT: u8 = 4;
const RIGHT: u8 = 8;

/// cells needed to draw `graph`
pub fn graph_width(graph: &Graph) -> i32 {
    (graph.max_columns * 2) as i32
}

pub fn colour(index: usize) -> Color {
    let [r, g, b] = crate::graph::colour_rgb(index);
    Color::Rgb(r, g, b)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GraphCell {
    pub glyph: char,
    pub colour: usize,
}

#[derive(Clone, Copy, Default)]
struct Slot {
    mask: u8,
    colour: usize,
    /// straight lanes win the colour of cells they share with turns
    priority: u8,
}

/// glyphs for `row`, one per cell; `None` is empty
pub fn row_cells(graph: &Graph, row: usize, head: bool) -> Vec<Option<GraphCell>> {
    let width = graph.max_columns * 2;
    let mut slots = vec![Slot::default(); width];
    let mut add = |cell: usize, mask: u8, colour: usize, priority: u8| {
        let slot = &mut slots[cell];
        slot.mask |= mask;
        if priority > slot.priority || slot.mask == mask {
            slot.colour = colour;
            slot.priority = priority;
        }
    };
    // a horizontal run in this row, from the cell of column `from` to the cell of `to`
    let run = |add: &mut dyn FnMut(usize, u8, usize, u8), from: usize, to: usize, colour: usize| {
        let (a, b) = (from * 2, to * 2);
        let (low, high) = (a.min(b), a.max(b));
        for cell in low + 1..high {
            add(cell, LEFT | RIGHT, colour, 1);
        }
        add(a, if b > a { RIGHT } else { LEFT }, colour, 1);
        add(b, if a > b { RIGHT } else { LEFT }, colour, 1);
    };

    let lines = &graph.rows[row];
    for &Segment {
        from,
        to,
        colour,
        locked_first,
    } in &lines.up
    {
        if from == to {
            add(to * 2, UP, colour, 2);
        } else if locked_first {
            // turned in the row above, arrives straight
            add(to * 2, UP, colour, 1);
        } else {
            add(from * 2, UP, colour, 1);
            run(&mut add, from, to, colour);
        }
    }
    for &Segment {
        from,
        to,
        colour,
        locked_first,
    } in &lines.down
    {
        if from == to {
            add(from * 2, DOWN, colour, 2);
        } else if locked_first {
            run(&mut add, from, to, colour);
            add(to * 2, DOWN, colour, 1);
        } else {
            // turns in the row below
            add(from * 2, DOWN, colour, 1);
        }
    }

    let node = graph.vertex_columns[row] * 2;
    let mut cells: Vec<Option<GraphCell>> = slots
        .iter()
        .map(|slot| {
            glyph(slot.mask).map(|glyph| GraphCell {
                glyph,
                colour: slot.colour,
            })
        })
        .collect();
    cells[node] = Some(GraphCell {
        glyph: if head { '○' } else { '●' },
        colour: graph.vertex_colours[row],
    });
    cells
}

fn glyph(mask: u8) -> Option<char> {
    Some(match mask {
        0 => return None,
        m if m == UP | DOWN => '│',
        m if m == LEFT | RIGHT => '─',
        m if m == DOWN | RIGHT => '╭',
        m if m == DOWN | LEFT => '╮',
        m if m == UP | RIGHT => '╰',
        m if m == UP | LEFT => '╯',
        m if m == UP | DOWN | RIGHT => '├',
        m if m == UP | DOWN | LEFT => '┤',
        m if m == LEFT | RIGHT | DOWN => '┬',
        m if m == LEFT | RIGHT | UP => '┴',
        m if m == UP => '╵',
        m if m == DOWN => '╷',
        m if m == LEFT => '╴',
        m if m == RIGHT => '╶',
        _ => '┼',
    })
}

pub struct RowGraph {
    pub graph: Rc<Graph>,
    pub row: usize,
    pub head: bool,
}

impl Atom<TuiContext> for RowGraph {
    fn measure(&self, _: &mut AtomCx<'_, TuiContext>, constraints: Constraints<i32>) -> Size<i32> {
        constraints.constrain(Size::new(graph_width(&self.graph), 1))
    }

    fn paint(&self, cx: &mut AtomCx<'_, TuiContext>, area: PhysicalRect) {
        let mut buffer = cx.context_mut().cells(area);
        for (x, cell) in row_cells(&self.graph, self.row, self.head)
            .into_iter()
            .enumerate()
        {
            if let Some(GraphCell {
                glyph,
                colour: index,
            }) = cell
            {
                buffer.set_cell(
                    x,
                    0,
                    Cell::new(glyph).style(CellStyle::new().foreground(colour(index))),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::CommitInfo;

    fn commit(hash: &str, parents: &[&str]) -> CommitInfo {
        CommitInfo {
            hash: hash.to_owned(),
            short_hash: hash.to_owned(),
            message: String::new(),
            author: String::new(),
            email: String::new(),
            timestamp: 0,
            parent_hashes: parents.iter().map(|p| p.to_string()).collect(),
        }
    }

    fn render(commits: &[CommitInfo]) -> Vec<String> {
        let graph = Graph::build(commits);
        (0..commits.len())
            .map(|row| {
                row_cells(&graph, row, false)
                    .into_iter()
                    .map(|cell| cell.map_or(' ', |cell| cell.glyph))
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect()
    }

    #[test]
    fn linear_history_is_one_lane() {
        let lines = render(&[commit("c", &["b"]), commit("b", &["a"]), commit("a", &[])]);
        assert_eq!(lines, ["●", "●", "●"]);
    }

    #[test]
    fn merge_branches_out_and_back() {
        // m merges side branch s into main; both come from base
        let lines = render(&[
            commit("m", &["a", "s"]),
            commit("s", &["base"]),
            commit("a", &["base"]),
            commit("base", &[]),
        ]);
        assert_eq!(lines, ["●─╮", "│ ●", "● │", "●─╯"]);
    }

    #[test]
    fn head_is_hollow() {
        let graph = Graph::build(&[commit("a", &[])]);
        assert_eq!(
            row_cells(&graph, 0, true)[0].map(|cell| cell.glyph),
            Some('○')
        );
    }
}
