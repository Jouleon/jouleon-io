//! Skeleton of an ink mask and its graph: branches (edges) between nodes.

use crate::ink::Mask;

/// The eight neighbours in circular order, starting above.
const RING: [(i32, i32); 8] = [
    (0, -1),
    (1, -1),
    (1, 0),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-1, 0),
    (-1, -1),
];

/// Thinning after Zhang and Suen (Communications of the ACM 27, 1984, p. 236): removes border
/// pixels in two alternating passes until lines are one pixel wide, without breaking them.
pub(crate) fn skeleton(mask: &Mask) -> Mask {
    let mut m = mask.clone();
    let mut ink: Vec<(i32, i32)> = (0..m.w * m.h)
        .filter(|i| m.px[*i])
        .map(|i| ((i % m.w) as i32, (i / m.w) as i32))
        .collect();
    loop {
        let mut changed = false;
        for pass in 0..2 {
            let del: Vec<bool> = ink
                .iter()
                .map(|&(x, y)| {
                    let n = RING.map(|(dx, dy)| m.at(x + dx, y + dy));
                    let count = n.iter().filter(|b| **b).count();
                    let steps = (0..8).filter(|&i| !n[i] && n[(i + 1) % 8]).count();
                    let [up, _, right, _, down, _, left, _] = n;
                    let sides = if pass == 0 {
                        !(up && right && down) && !(right && down && left)
                    } else {
                        !(up && right && left) && !(up && down && left)
                    };
                    (2..=6).contains(&count) && steps == 1 && sides
                })
                .collect();
            let w = m.w;
            let mut k = 0;
            ink.retain(|&(x, y)| {
                k += 1;
                if del[k - 1] {
                    m.px[y as usize * w + x as usize] = false;
                    changed = true;
                }
                !del[k - 1]
            });
        }
        if !changed {
            return m;
        }
    }
}

/// An end of an edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum End {
    /// Joins node `.0`.
    Node(usize),
    /// A free end of the stroke.
    Free,
}

/// A stretch of stroke without a branch.
#[derive(Debug, Clone)]
pub(crate) struct Edge {
    /// Skeleton pixels from the first to the second end, without the node pixels.
    pub path: Vec<(i32, i32)>,
    /// The ends, at the first and the last pixel of `path`.
    pub ends: [End; 2],
}

impl Edge {
    /// Number of skeleton pixels.
    pub fn len(&self) -> usize {
        self.path.len()
    }
}

/// Edges and nodes of a skeleton. A node is a group of touching branch pixels.
#[derive(Debug, Clone, Default)]
pub(crate) struct Graph {
    pub edges: Vec<Edge>,
    /// Pixels of every node.
    pub nodes: Vec<Vec<(i32, i32)>>,
}

/// The graph of `s`: pixels with one or two neighbours belong to edges, pixels with three or more
/// to nodes. Corners and steps of a line can have three neighbours too; such a node joins only
/// two edges and is dissolved again.
pub(crate) fn graph(s: &Mask) -> Graph {
    let (w, h) = (s.w as i32, s.h as i32);
    let id = |x: i32, y: i32| (y * w + x) as usize;
    // Branches at a pixel: runs of neighbours around the ring (a diagonal step next to a
    // straight one is the same branch).
    let branches = |x: i32, y: i32| {
        let n = RING.map(|(dx, dy)| s.at(x + dx, y + dy));
        (0..8).filter(|&i| !n[i] && n[(i + 1) % 8]).count()
    };
    const NONE: usize = usize::MAX;
    let mut node_of = vec![NONE; s.px.len()];
    let mut nodes: Vec<Vec<(i32, i32)>> = Vec::new();
    let is_node: Vec<bool> = (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .map(|(x, y)| {
            s.at(x, y) && RING.iter().filter(|(dx, dy)| s.at(x + dx, y + dy)).count() >= 3
        })
        .collect();
    for i in 0..is_node.len() {
        if !is_node[i] || node_of[i] != NONE {
            continue;
        }
        let k = nodes.len();
        let mut group = vec![(i as i32 % w, i as i32 / w)];
        node_of[i] = k;
        let mut next = 0;
        while next < group.len() {
            let (x, y) = group[next];
            next += 1;
            for (dx, dy) in RING {
                let (a, b) = (x + dx, y + dy);
                if s.at(a, b) && is_node[id(a, b)] && node_of[id(a, b)] == NONE {
                    node_of[id(a, b)] = k;
                    group.push((a, b));
                }
            }
        }
        nodes.push(group);
    }
    let mut used = vec![false; s.px.len()];
    let mut edges = Vec::new();
    // Straight neighbours first, so that a stair step is not skipped.
    let order = [0usize, 2, 4, 6, 1, 3, 5, 7].map(|i| RING[i]);
    let walk = |start: (i32, i32), used: &mut Vec<bool>, from: Option<usize>| {
        let mut path = vec![start];
        used[id(start.0, start.1)] = true;
        let mut end = End::Free;
        'walk: loop {
            let (x, y) = path[path.len() - 1];
            for (dx, dy) in order {
                let (a, b) = (x + dx, y + dy);
                if s.at(a, b) && !is_node[id(a, b)] && !used[id(a, b)] {
                    used[id(a, b)] = true;
                    path.push((a, b));
                    continue 'walk;
                }
            }
            for (dx, dy) in order {
                let (a, b) = (x + dx, y + dy);
                if s.at(a, b) && is_node[id(a, b)] {
                    let k = node_of[id(a, b)];
                    // Not straight back into the node the walk came from.
                    if path.len() > 2 || Some(k) != from {
                        end = End::Node(k);
                        break;
                    }
                }
            }
            return (path, end);
        }
    };
    for (k, group) in nodes.iter().enumerate() {
        for &(x, y) in group {
            for (dx, dy) in order {
                let (a, b) = (x + dx, y + dy);
                if s.at(a, b) && !is_node[id(a, b)] && !used[id(a, b)] {
                    let (path, end) = walk((a, b), &mut used, Some(k));
                    edges.push(Edge {
                        path,
                        ends: [End::Node(k), end],
                    });
                }
            }
        }
    }
    // Strokes without a node: from a free end, then closed loops from anywhere.
    for only_ends in [true, false] {
        for y in 0..h {
            for x in 0..w {
                if s.at(x, y)
                    && !is_node[id(x, y)]
                    && !used[id(x, y)]
                    && (!only_ends || branches(x, y) <= 1)
                {
                    let (path, end) = walk((x, y), &mut used, None);
                    edges.push(Edge {
                        path,
                        ends: [End::Free, end],
                    });
                }
            }
        }
    }
    let mut g = Graph { edges, nodes };
    g.dissolve();
    g
}

impl Graph {
    /// Turns every node that joins only two edge ends into a stretch of one edge, and one with a
    /// single edge into its free end.
    pub fn dissolve(&mut self) {
        let mut at: Vec<Vec<usize>> = vec![Vec::new(); self.nodes.len()];
        for (i, e) in self.edges.iter().enumerate() {
            for end in e.ends {
                if let End::Node(n) = end {
                    at[n].push(i);
                }
            }
        }
        let mut gone = vec![false; self.edges.len()];
        for n in 0..self.nodes.len() {
            let here = End::Node(n);
            match at[n][..] {
                [a] => {
                    let e = &mut self.edges[a];
                    let middle = self.nodes[n][self.nodes[n].len() / 2];
                    if e.ends[1] == here {
                        e.path.push(middle);
                        e.ends[1] = End::Free;
                    } else {
                        e.path.insert(0, middle);
                        e.ends[0] = End::Free;
                    }
                }
                [a, b] if a != b => {
                    // a runs to the node, b away from it.
                    let mut first = self.edges[a].clone();
                    if first.ends[1] != here {
                        first.path.reverse();
                        first.ends.reverse();
                    }
                    let mut second = self.edges[b].clone();
                    if second.ends[0] != here {
                        second.path.reverse();
                        second.ends.reverse();
                    }
                    first.path.push(self.nodes[n][self.nodes[n].len() / 2]);
                    first.path.append(&mut second.path);
                    first.ends[1] = second.ends[1];
                    self.edges[a] = first;
                    gone[b] = true;
                    if let End::Node(m) = second.ends[1] {
                        for i in &mut at[m] {
                            if *i == b {
                                *i = a;
                            }
                        }
                    }
                }
                _ => continue,
            }
            self.nodes[n].clear();
        }
        let mut i = 0;
        self.edges.retain(|_| {
            i += 1;
            !gone[i - 1]
        });
    }
}

/// Union-find.
#[derive(Debug, Clone)]
pub(crate) struct Groups(Vec<usize>);

impl Groups {
    pub fn new(n: usize) -> Self {
        Self((0..n).collect())
    }

    pub fn find(&mut self, mut i: usize) -> usize {
        while self.0[i] != i {
            self.0[i] = self.0[self.0[i]];
            i = self.0[i];
        }
        i
    }

    pub fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        self.0[a.max(b)] = a.min(b);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(w: usize, h: usize, rects: &[(usize, usize, usize, usize)]) -> Mask {
        let mut m = Mask::new(w, h);
        for &(x0, y0, x1, y1) in rects {
            for y in y0..=y1 {
                for x in x0..=x1 {
                    m.px[y * w + x] = true;
                }
            }
        }
        m
    }

    #[test]
    fn a_thick_line_becomes_one_edge() {
        let g = graph(&skeleton(&lines(60, 20, &[(5, 8, 50, 12)])));
        assert_eq!((g.edges.len(), g.nodes.len()), (1, 0));
        assert_eq!(g.edges[0].ends, [End::Free, End::Free]);
        assert!(g.edges[0].len() > 35);
    }

    #[test]
    fn a_tee_has_three_edges_at_one_node() {
        let g = graph(&skeleton(&lines(
            60,
            50,
            &[(5, 8, 50, 11), (26, 8, 29, 45)],
        )));
        assert_eq!((g.edges.len(), g.nodes.len()), (3, 1));
        assert!(g.edges.iter().all(|e| e.ends.contains(&End::Node(0))));
    }

    #[test]
    fn a_ring_is_kept() {
        let m = lines(
            40,
            40,
            &[
                (5, 5, 35, 7),
                (5, 33, 35, 35),
                (5, 5, 7, 35),
                (33, 5, 35, 35),
            ],
        );
        // Corner pixels may stay as nodes; nothing gets lost.
        let g = graph(&skeleton(&m));
        assert!(g.edges.iter().map(Edge::len).sum::<usize>() > 80);
        let mut groups = Groups::new(g.edges.len() + g.nodes.len());
        for (i, e) in g.edges.iter().enumerate() {
            for end in e.ends {
                if let End::Node(n) = end {
                    groups.join(i, g.edges.len() + n);
                }
            }
        }
        assert!((0..g.edges.len()).all(|i| groups.find(i) == groups.find(0)));
    }

    #[test]
    fn empty_and_full_masks_do_not_fail() {
        assert!(graph(&skeleton(&Mask::new(5, 5))).edges.is_empty());
        graph(&skeleton(&lines(30, 30, &[(0, 0, 29, 29)])));
        graph(&skeleton(&lines(1, 1, &[(0, 0, 0, 0)])));
    }
}
