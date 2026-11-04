//! Commit graph layout.
//!
//! The layout algorithm (`determine_path` and helpers), color palette and grid
//! constants are ported from the Git Graph VS Code extension by mhutchie
//! (<https://github.com/mhutchie/vscode-git-graph>, `web/graph.ts`), based on
//! its last MIT-licensed version (commit 4af8583, 2019-05-09). Its license is
//! reproduced in `licenses/LICENSE-vscode-git-graph`.

use std::collections::HashMap;

use crate::git::CommitInfo;

// Grid configuration
pub const GRID_X: f32 = 16.0;
pub const GRID_Y: f32 = 24.0;
pub const OFFSET_X: f32 = 16.0;
pub const OFFSET_Y: f32 = 12.0;
pub const CURVE_D: f32 = GRID_Y * 0.8; // 19.2 for Bezier control points

/// Color palette from GitGraph (12 colors)
pub const COLORS: &[[u8; 3]] = &[
    [0x00, 0x85, 0xd9], // #0085d9
    [0xd9, 0x00, 0x8f], // #d9008f
    [0x00, 0xd9, 0x0a], // #00d90a
    [0xd9, 0x85, 0x00], // #d98500
    [0xa3, 0x00, 0xd9], // #a300d9
    [0xff, 0x00, 0x00], // #ff0000
    [0x00, 0xd9, 0xcc], // #00d9cc
    [0xe1, 0x38, 0xe8], // #e138e8
    [0x85, 0xd9, 0x00], // #85d900
    [0xdc, 0x5b, 0x23], // #dc5b23
    [0x6f, 0x24, 0xd6], // #6f24d6
    [0xff, 0xcc, 0x00], // #ffcc00
];

pub fn colour_rgb(idx: usize) -> [u8; 3] {
    COLORS[idx % COLORS.len()]
}

#[derive(Clone, Copy, Debug)]
struct Point {
    x: usize,
    y: usize,
}

#[derive(Clone, Debug)]
struct Line {
    p1: Point,
    p2: Point,
    locked_first: bool,
}

/// One line of the graph between a row and the row below it.
///
/// The layout only ever connects adjacent rows, so every line in the graph is
/// one of these, and each row can be drawn on its own from [`Graph::rows`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    /// column in the upper row
    pub from: usize,
    /// column in the lower row
    pub to: usize,
    pub colour: usize,
    /// when the column changes, whether the transition happens next to the upper
    /// row (true: the line moves right, or a merge joins an existing branch) or
    /// next to the lower row (false)
    pub locked_first: bool,
}

/// The segments touching one row.
#[derive(Clone, Debug, Default)]
pub struct RowLines {
    /// segments arriving from the row above
    pub up: Vec<Segment>,
    /// segments leaving to the row below
    pub down: Vec<Segment>,
}

/// Track which columns are used at each vertex row
#[derive(Clone, Debug)]
struct UnavailablePoint {
    connects_to: Option<usize>, // vertex id this connects to
    on_branch: usize,           // branch index
}

#[derive(Clone, Debug)]
struct Vertex {
    id: usize,
    x: usize,
    next_x: usize,
    children: Vec<usize>,
    parents: Vec<usize>, // indices into commits (vertex ids)
    next_parent: usize,
    on_branch: Option<usize>,
    unavailable: Vec<Option<UnavailablePoint>>, // indexed by column
}

impl Vertex {
    fn new(id: usize) -> Self {
        Vertex {
            id,
            x: 0,
            next_x: 0,
            children: Vec::new(),
            parents: Vec::new(),
            next_parent: 0,
            on_branch: None,
            unavailable: Vec::new(),
        }
    }

    fn get_point(&self) -> Point {
        Point {
            x: self.x,
            y: self.id,
        }
    }

    fn get_next_point(&self) -> Point {
        Point {
            x: self.next_x,
            y: self.id,
        }
    }

    fn get_next_parent(&self) -> Option<usize> {
        if self.next_parent < self.parents.len() {
            Some(self.parents[self.next_parent])
        } else {
            None
        }
    }

    fn is_not_on_branch(&self) -> bool {
        self.on_branch.is_none()
    }

    fn is_merge(&self) -> bool {
        self.parents.len() > 1
    }

    fn register_unavailable_point(
        &mut self,
        col: usize,
        connects_to: Option<usize>,
        branch: usize,
    ) {
        while self.unavailable.len() <= col {
            self.unavailable.push(None);
        }
        self.unavailable[col] = Some(UnavailablePoint {
            connects_to,
            on_branch: branch,
        });
        // Update next_x to be past all unavailable columns
        self.next_x = self.unavailable.len();
    }

    fn get_point_connecting_to(&self, target_vertex: usize, target_branch: usize) -> Option<usize> {
        for (col, slot) in self.unavailable.iter().enumerate() {
            if let Some(up) = slot
                && up.connects_to == Some(target_vertex)
                && up.on_branch == target_branch
            {
                return Some(col);
            }
        }
        None
    }
}

#[derive(Clone, Debug)]
struct Branch {
    colour: usize,
    lines: Vec<Line>,
    end: usize,
}

pub struct Graph {
    pub vertex_columns: Vec<usize>,  // x-column for each commit
    pub vertex_colours: Vec<usize>,  // colour index for each commit
    /// line segments touching each row, indexed like `vertex_columns`
    pub rows: Vec<RowLines>,
    /// number of columns used by commits and lines
    pub max_columns: usize,
}

impl Graph {
    pub fn build(commits: &[CommitInfo]) -> Self {
        if commits.is_empty() {
            return Graph {
                vertex_columns: Vec::new(),
                vertex_colours: Vec::new(),
                rows: Vec::new(),
                max_columns: 0,
            };
        }

        // Build hash -> index map
        let hash_to_idx: HashMap<&str, usize> = commits
            .iter()
            .enumerate()
            .map(|(i, c)| (c.hash.as_str(), i))
            .collect();

        // Build vertices
        let mut vertices: Vec<Vertex> = commits
            .iter()
            .enumerate()
            .map(|(i, _)| Vertex::new(i))
            .collect();

        // Set up parent-child relationships
        for (i, commit) in commits.iter().enumerate() {
            for parent_hash in &commit.parent_hashes {
                if let Some(&parent_idx) = hash_to_idx.get(parent_hash.as_str()) {
                    vertices[i].parents.push(parent_idx);
                    vertices[parent_idx].children.push(i);
                }
            }
        }

        let mut branches: Vec<Branch> = Vec::new();
        let mut available_colours: Vec<usize> = Vec::new(); // colour -> end vertex index

        // Process all vertices
        let mut i = 0;
        while i < vertices.len() {
            // Process all unassigned parents of this vertex
            loop {
                let has_parent = vertices[i].get_next_parent().is_some();
                let not_on_branch = vertices[i].is_not_on_branch();

                if has_parent || not_on_branch {
                    Self::determine_path(
                        i,
                        &mut vertices,
                        &mut branches,
                        &mut available_colours,
                    );
                } else {
                    break;
                }

                // Check if there are more unprocessed parents
                if vertices[i].get_next_parent().is_none() {
                    break;
                }
            }
            i += 1;
        }

        // Collect results
        let mut max_columns = 0;
        let vertex_columns: Vec<usize> = vertices.iter().map(|v| {
            if v.x + 1 > max_columns {
                max_columns = v.x + 1;
            }
            v.x
        }).collect();

        let vertex_colours: Vec<usize> = vertices
            .iter()
            .map(|v| {
                v.on_branch
                    .map(|b| branches[b].colour)
                    .unwrap_or(0)
            })
            .collect();

        let mut rows = vec![RowLines::default(); vertices.len()];
        for branch in &branches {
            for line in &branch.lines {
                debug_assert_eq!(
                    line.p2.y,
                    line.p1.y + 1,
                    "graph lines connect adjacent rows"
                );
                max_columns = max_columns.max(line.p1.x.max(line.p2.x) + 1);
                let segment = Segment {
                    from: line.p1.x,
                    to: line.p2.x,
                    colour: branch.colour,
                    locked_first: line.locked_first,
                };
                rows[line.p1.y].down.push(segment);
                rows[line.p2.y].up.push(segment);
            }
        }

        Graph {
            vertex_columns,
            vertex_colours,
            rows,
            max_columns,
        }
    }

    fn determine_path(
        start_at: usize,
        vertices: &mut [Vertex],
        branches: &mut Vec<Branch>,
        available_colours: &mut Vec<usize>,
    ) {
        let parent_id = vertices[start_at].get_next_parent();
        let is_not_on_branch = vertices[start_at].is_not_on_branch();

        let last_point = if is_not_on_branch {
            vertices[start_at].get_next_point()
        } else {
            vertices[start_at].get_point()
        };

        // Check if this is a merge case:
        // - vertex is a merge (2+ parents)
        // - vertex is already on a branch
        // - parent is already on a branch
        let is_merge_case = if let Some(pid) = parent_id {
            vertices[start_at].is_merge()
                && !is_not_on_branch
                && !vertices[pid].is_not_on_branch()
        } else {
            false
        };

        if is_merge_case {
            Self::determine_path_merge(
                start_at,
                parent_id.unwrap(),
                last_point,
                vertices,
                branches,
            );
        } else {
            Self::determine_path_normal(
                start_at,
                parent_id,
                last_point,
                vertices,
                branches,
                available_colours,
            );
        }
    }

    fn determine_path_normal(
        start_at: usize,
        parent_id: Option<usize>,
        mut last_point: Point,
        vertices: &mut [Vertex],
        branches: &mut Vec<Branch>,
        available_colours: &mut Vec<usize>,
    ) {
        // Create a new branch
        let colour = Self::get_available_colour(start_at, available_colours);
        let branch_idx = branches.len();
        branches.push(Branch {
            colour,
            lines: Vec::new(),
            end: vertices.len(),
        });

        // Add starting vertex to branch, unless it is already on one (like upstream's
        // addToBranch): a merge keeps its first branch when a later parent starts another
        if vertices[start_at].is_not_on_branch() {
            vertices[start_at].on_branch = Some(branch_idx);
            vertices[start_at].x = last_point.x;
        }
        vertices[start_at].register_unavailable_point(
            last_point.x,
            Some(start_at),
            branch_idx,
        );

        let mut current_vertex_id = start_at;
        let mut current_parent_id = parent_id;
        let mut end_i = vertices.len();

        for i in (start_at + 1)..vertices.len() {
            let Some(target_parent) = current_parent_id else {
                end_i = i;
                break;
            };

            // Determine the point for this row
            let cur_point = if target_parent == i && !vertices[i].is_not_on_branch() {
                // Reached the parent and it's already on a branch - use its position
                vertices[i].get_point()
            } else {
                vertices[i].get_next_point()
            };

            // Add line segment
            let locked_first = last_point.x < cur_point.x;
            branches[branch_idx].lines.push(Line {
                p1: last_point,
                p2: cur_point,
                locked_first,
            });

            vertices[i].register_unavailable_point(
                cur_point.x,
                Some(target_parent),
                branch_idx,
            );
            last_point = cur_point;

            // Check if we've reached the parent
            if target_parent == i {
                vertices[current_vertex_id].next_parent += 1;

                // Add parent to this branch if not already on one
                if vertices[i].is_not_on_branch() {
                    vertices[i].on_branch = Some(branch_idx);
                    vertices[i].x = cur_point.x;
                }

                // Continue with parent's next parent
                current_vertex_id = i;
                current_parent_id = vertices[i].get_next_parent();

                if current_parent_id.is_none() {
                    end_i = i + 1;
                    break;
                }

                // Upstream determinePath ends the branch here when the parent was
                // already on a branch; this port keeps tracing instead.
            }
        }

        branches[branch_idx].end = end_i;
        if available_colours.len() > colour {
            available_colours[colour] = end_i;
        }
    }

    fn determine_path_merge(
        start_at: usize,
        parent_id: usize,
        mut last_point: Point,
        vertices: &mut [Vertex],
        branches: &mut [Branch],
    ) {
        let parent_branch = vertices[parent_id].on_branch.unwrap();

        for i in (start_at + 1)..vertices.len() {
            // Look for existing connection point to parent
            let connecting_col =
                vertices[i].get_point_connecting_to(parent_id, parent_branch);

            let (cur_point, found) = if let Some(col) = connecting_col {
                (Point { x: col, y: i }, true)
            } else if i == parent_id {
                (vertices[i].get_point(), true)
            } else {
                (vertices[i].get_next_point(), false)
            };

            let locked_first = if !found && i != parent_id {
                last_point.x < cur_point.x
            } else {
                true
            };

            branches[parent_branch].lines.push(Line {
                p1: last_point,
                p2: cur_point,
                locked_first,
            });

            vertices[i].register_unavailable_point(
                cur_point.x,
                Some(parent_id),
                parent_branch,
            );
            last_point = cur_point;

            if found {
                vertices[start_at].next_parent += 1;
                break;
            }
        }
    }

    fn get_available_colour(start_at: usize, available_colours: &mut Vec<usize>) -> usize {
        for (i, &end) in available_colours.iter().enumerate() {
            if start_at >= end {
                return i;
            }
        }
        available_colours.push(0);
        available_colours.len() - 1
    }
}
