//! Wires of a drawing between given part boxes ([`trace`]).

use std::collections::{BTreeMap, VecDeque};

use serde::{Deserialize, Serialize};

use crate::graph::{graph, skeleton, Edge, End, Graph, Groups};
use crate::image::{GrayImage, Point, Rect};
use crate::ink::{self, Mask};

/// Longer side the photo is reduced to before tracing, px.
pub const WORKING_SIDE: u32 = 1600;

/// A picture whose longer side is below this, px, is small ([`Trace::small`]).
pub const SMALL_SIDE: u32 = 1000;

/// What the user decided about a crossing of two wires.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CrossingChoice {
    /// Place in the photo, px (the nearest crossing within 3 % of the longer side is meant).
    pub at: Point,
    /// True: the wires are connected there.
    pub connected: bool,
}

/// Where a wire meets a part box.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Contact {
    /// Index of the part box given to [`trace`].
    pub part: usize,
    /// Place at the edge of the box, px.
    pub at: Point,
}

/// A connected wire: every contact is on one net.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Net {
    /// Contacts with part boxes. A box can occur twice (a wire around a part, or a box drawn over
    /// a branch).
    pub contacts: Vec<Contact>,
    /// Centre lines of the wire for display, px. Empty for parts that touch each other.
    pub lines: Vec<Vec<Point>>,
    /// No wire is seen: the boxes of two parts touch or overlap, with ink running from one into
    /// the other.
    #[serde(default)]
    pub touching: bool,
}

/// Four strokes that meet in one place.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Crossing {
    /// Place, px.
    pub at: Point,
    /// True if the wires were taken as connected.
    pub connected: bool,
    /// True if a dot was seen in the drawing.
    pub dot: bool,
    /// True if [`TraceOptions::crossings`] decided it.
    pub decided: bool,
}

/// What lies opposite of a loose wire end.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum GapTo {
    /// Another net (index in [`Trace::nets`]).
    Net(usize),
    /// A part box (index).
    Part(usize),
}

/// A wire end that stops shortly before another wire or a part. It is **not** connected; the
/// user decides.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Gap {
    /// Net of the loose end (index in [`Trace::nets`]).
    pub net: usize,
    /// The loose end, px.
    pub from: Point,
    /// The nearest place of the other side, px.
    pub to: Point,
    /// The other side.
    pub target: GapTo,
}

/// Options of [`trace`].
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct TraceOptions {
    /// Decisions of the user about crossings.
    pub crossings: Vec<CrossingChoice>,
}

/// Result of [`trace`]. Coordinates are px of the image given.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Trace {
    /// Wires with at least one contact, in order of their first contact (part order).
    pub nets: Vec<Net>,
    /// Every place where two wires cross, for the user to check.
    pub crossings: Vec<Crossing>,
    /// Loose ends close to something.
    pub gaps: Vec<Gap>,
    /// Width of the pen strokes, px.
    pub stroke_width: f32,
    /// The paper is squared or lined and the pattern was removed.
    pub printed_paper: bool,
    /// The longer side of the picture is below [`SMALL_SIDE`]: wires side by side may run
    /// together and count as connected.
    #[serde(default)]
    pub small: bool,
    /// The pattern of the paper is as dark as the drawing: the nets are not reliable.
    pub pattern_left: bool,
}

/// The working picture: ink outside the part boxes with its graph.
struct Work<'a> {
    boxes: &'a [Rect],
    stroke: f32,
    graph: Graph,
    /// Group of connected edges per edge.
    groups: Groups,
    /// Nearest edge per pixel of the masked ink, `u32::MAX` for none.
    edge_of: Vec<u32>,
    mask: Mask,
}

/// Distance up to which a wire end belongs to a box, px.
fn close(stroke: f32) -> f32 {
    1.5 * stroke + 2.0
}

fn px(p: (i32, i32)) -> Point {
    Point::new(p.0 as f32 + 0.5, p.1 as f32 + 0.5)
}

/// Traces the wires of a drawing.
///
/// `parts` are the boxes around the part symbols and `texts` those around labels, px; they may
/// reach over the edge of the picture. The ink inside the part boxes is left out, everything
/// connected outside of them is one wire. Two wires that cross are connected only if a dot is
/// drawn there; every crossing is reported in [`Trace::crossings`] either way. A gap in a wire
/// is reported in [`Trace::gaps`], never closed (the unevenness of a pen stroke, about its own
/// width, is). The function does not fail: a picture without wires gives no nets.
pub fn trace(image: &GrayImage, parts: &[Rect], texts: &[Rect], options: &TraceOptions) -> Trace {
    let (img, k) = image.reduced(WORKING_SIDE);
    let scale = |r: &Rect| {
        let r = r.ordered();
        Rect::new(r.x0 / k, r.y0 / k, r.x1 / k, r.y1 / k)
    };
    let boxes: Vec<Rect> = parts.iter().map(scale).collect();
    let texts: Vec<Rect> = texts.iter().map(scale).collect();

    let found = ink::find(&img);
    let stroke = found.mask.stroke_width().max(1.0);
    let ink = found
        .mask
        .closed((0.6 * stroke).round().clamp(1.0, 3.0) as usize);
    let mut mask = ink.clone();
    for b in &boxes {
        for (x, y) in pixels(b, mask.w, mask.h) {
            mask.px[y * mask.w + x] = false;
        }
    }
    let writing = drop_labels(&mut mask, &texts, stroke);

    let mut g = tidy(graph(&skeleton(&mask)), &boxes, stroke);
    drop_writing(&mut g, &writing, mask.w, &boxes, stroke);
    let dist = depth(&mask);
    let choices: Vec<CrossingChoice> = options
        .crossings
        .iter()
        .map(|c| CrossingChoice {
            at: Point::new(c.at.x / k, c.at.y / k),
            ..*c
        })
        .collect();
    let (groups, crossings) = connect(&g, &dist, mask.w, stroke, &choices);
    let edge_of = nearest_edge(&g, &mask);
    let mut work = Work {
        boxes: &boxes,
        stroke,
        graph: g,
        groups,
        edge_of,
        mask,
    };
    let mut contacts = work.contacts();
    let touching = touching(&boxes, &ink, &contacts, stroke);

    // Number the groups by their first contact.
    contacts.sort_by_key(|(c, _)| c.part);
    let mut net_of: BTreeMap<usize, usize> = BTreeMap::new();
    let mut nets: Vec<Net> = Vec::new();
    for (c, group) in contacts {
        let n = *net_of.entry(group).or_insert_with(|| {
            nets.push(Net::default());
            nets.len() - 1
        });
        nets[n].contacts.push(c);
    }
    for i in 0..work.graph.edges.len() {
        let group = work.groups.find(i);
        if let Some(&n) = net_of.get(&group) {
            nets[n].lines.push(outline(&work.graph, i));
        }
    }
    let gaps = work.gaps(&nets, &net_of);
    nets.extend(touching.into_iter().map(|contacts| Net {
        contacts,
        lines: Vec::new(),
        touching: true,
    }));

    let mut out = Trace {
        nets,
        // Crossings of strokes that touch no part are writing or a frame.
        crossings: crossings
            .into_iter()
            .filter(|(_, edges)| {
                edges
                    .iter()
                    .any(|e| net_of.contains_key(&work.groups.find(*e)))
            })
            .map(|(c, _)| c)
            .collect(),
        gaps,
        stroke_width: stroke,
        printed_paper: found.pattern,
        small: image.width().max(image.height()) < SMALL_SIDE,
        pattern_left: found.pattern_left,
    };
    out.scale(k);
    out
}

impl Trace {
    fn scale(&mut self, k: f32) {
        let s = |p: &mut Point| *p = Point::new(p.x * k, p.y * k);
        for n in &mut self.nets {
            n.contacts.iter_mut().for_each(|c| s(&mut c.at));
            n.lines.iter_mut().flatten().for_each(s);
        }
        self.crossings.iter_mut().for_each(|c| s(&mut c.at));
        for g in &mut self.gaps {
            s(&mut g.from);
            s(&mut g.to);
        }
        self.stroke_width *= k;
    }
}

/// Pixels of `r` inside a picture of `w` × `h`.
fn pixels(r: &Rect, w: usize, h: usize) -> impl Iterator<Item = (usize, usize)> {
    // `as usize` saturates: negative edges become 0.
    let (x0, x1) = (r.x0.round() as usize, (r.x1.round() as usize).min(w));
    let (y0, y1) = (r.y0.round() as usize, (r.y1.round() as usize).min(h));
    (y0..y1).flat_map(move |y| (x0..x1).map(move |x| (x, y)))
}

/// Removes the strokes that lie almost completely (80 %) in text boxes, and specks. A wire that
/// runs through a text box stays. Returns the pixels inside of text boxes.
fn drop_labels(mask: &mut Mask, texts: &[Rect], stroke: f32) -> Vec<bool> {
    let (w, h) = (mask.w, mask.h);
    let mut in_text = vec![false; w * h];
    for t in texts {
        for (x, y) in pixels(t, w, h) {
            in_text[y * w + x] = true;
        }
    }
    let mut seen = vec![false; w * h];
    for start in 0..w * h {
        if !mask.px[start] || seen[start] {
            continue;
        }
        seen[start] = true;
        let mut group = vec![start];
        let mut next = 0;
        while next < group.len() {
            let (x, y) = ((group[next] % w) as i32, (group[next] / w) as i32);
            next += 1;
            for dy in -1..=1 {
                for dx in -1..=1 {
                    if mask.at(x + dx, y + dy) {
                        let i = (y + dy) as usize * w + (x + dx) as usize;
                        if !seen[i] {
                            seen[i] = true;
                            group.push(i);
                        }
                    }
                }
            }
        }
        let text = group.iter().filter(|i| in_text[**i]).count();
        if 10 * text >= 8 * group.len() || (group.len() as f32) < 0.5 * stroke * stroke {
            for i in group {
                mask.px[i] = false;
            }
        }
    }
    in_text
}

/// Removes writing that touches a wire: strokes almost completely (80 %) in a text box that
/// branch off from a wire going straight on.
fn drop_writing(g: &mut Graph, in_text: &[bool], w: usize, boxes: &[Rect], stroke: f32) {
    let reach = (5.0 * stroke) as usize;
    // Letters hang on letters: a few rounds from the wire outwards.
    for _ in 0..6 {
        let mut at_node: Vec<Vec<(usize, Point)>> = vec![Vec::new(); g.nodes.len()];
        for (i, e) in g.edges.iter().enumerate() {
            for (k, end) in e.ends.iter().enumerate() {
                if let End::Node(n) = end {
                    let j = reach.min(e.len() - 1);
                    let j = if k == 0 { j } else { e.len() - 1 - j };
                    at_node[*n].push((i, px(e.path[j])));
                }
            }
        }
        let text = |e: &Edge| {
            let n = e.path.iter();
            let n = n.filter(|(x, y)| in_text[*y as usize * w + *x as usize]);
            10 * n.count() >= 8 * e.len()
        };
        let lead = |e: &Edge| {
            [(e.ends[0], e.path[0]), (e.ends[1], e.path[e.len() - 1])]
                .into_iter()
                .any(|(end, p)| {
                    end == End::Free && boxes.iter().any(|b| b.distance(px(p)) <= close(stroke))
                })
        };
        let branch: Vec<bool> =
            g.edges
                .iter()
                .enumerate()
                .map(|(i, e)| {
                    text(e)
                        && !lead(e)
                        && e.ends.iter().any(|end| {
                            let End::Node(n) = end else { return false };
                            let c = middle(&g.nodes[*n]);
                            let others: Vec<Point> = at_node[*n]
                                .iter()
                                .filter(|(k, _)| *k != i)
                                .map(|(_, p)| *p)
                                .collect();
                            others.iter().enumerate().any(|(k, a)| {
                                others[k + 1..].iter().any(|b| straight(c, *a, *b) > 0.9)
                            })
                        })
                })
                .collect();
        if !branch.contains(&true) {
            return;
        }
        let mut k = branch.iter();
        g.edges.retain(|_| !k.next().copied().unwrap_or(false));
        g.dissolve();
    }
}

/// Middle of the pixels of a node.
fn middle(node: &[(i32, i32)]) -> Point {
    let len = node.len().max(1) as f32;
    let s = node.iter().fold(Point::default(), |s, p| {
        let p = px(*p);
        Point::new(s.x + p.x, s.y + p.y)
    });
    Point::new(s.x / len, s.y / len)
}

/// How straight the way a → c → b is: cosine between one stroke and the continuation of the
/// other, 1 for straight on.
fn straight(c: Point, a: Point, b: Point) -> f32 {
    let (u, v) = ((a.x - c.x, a.y - c.y), (c.x - b.x, c.y - b.y));
    let len = u.0.hypot(u.1) * v.0.hypot(v.1);
    if len > 0.0 {
        (u.0 * v.0 + u.1 * v.1) / len
    } else {
        -1.0
    }
}

/// Distance of every ink pixel to the nearest paper pixel, px (chamfer 3-4, divided by 3).
fn depth(mask: &Mask) -> Vec<f32> {
    let (w, h) = (mask.w, mask.h);
    let mut d: Vec<i32> = mask
        .px
        .iter()
        .map(|p| if *p { 1 << 20 } else { 0 })
        .collect();
    let at = |d: &[i32], x: i32, y: i32| {
        if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 {
            0
        } else {
            d[y as usize * w + x as usize]
        }
    };
    let steps = [(-1, 0, 3), (0, -1, 3), (-1, -1, 4), (1, -1, 4)];
    for back in [false, true] {
        for i in 0..w * h {
            let i = if back { w * h - 1 - i } else { i };
            if d[i] > 0 {
                let (x, y) = ((i % w) as i32, (i / w) as i32);
                let s = if back { -1 } else { 1 };
                for (dx, dy, c) in steps {
                    d[i] = d[i].min(at(&d, x + s * dx, y + s * dy) + c);
                }
            }
        }
    }
    d.into_iter().map(|v| v as f32 / 3.0).collect()
}

/// Cleans the graph: short free branches (unevenness of thick strokes) go, nodes that a short
/// edge separates become one (two strokes that cross usually give two nodes side by side).
fn tidy(mut g: Graph, boxes: &[Rect], stroke: f32) -> Graph {
    let near_box = |p: (i32, i32)| {
        boxes
            .iter()
            .any(|b| b.distance(px(p)) <= 1.5 * stroke + 2.0)
    };
    let spur = |e: &Edge| {
        let free = match e.ends {
            [End::Node(_), End::Free] => e.path[e.path.len() - 1],
            [End::Free, End::Node(_)] => e.path[0],
            _ => return false,
        };
        (e.len() as f32) < 1.5 * stroke + 1.0 && !near_box(free)
    };
    g.edges.retain(|e| !spur(e));
    g.dissolve();
    // Join the nodes of short edges.
    let mut nodes = Groups::new(g.nodes.len());
    let short = |e: &Edge| {
        matches!(e.ends, [End::Node(a), End::Node(b)] if a != b) && (e.len() as f32) < 2.0 * stroke
    };
    for e in g.edges.iter().filter(|e| short(e)) {
        if let [End::Node(a), End::Node(b)] = e.ends {
            nodes.join(a, b);
        }
    }
    let mut extra: Vec<(usize, Vec<(i32, i32)>)> = Vec::new();
    g.edges.retain(|e| {
        let [End::Node(a), End::Node(b)] = e.ends else {
            return true;
        };
        // Only edges inside a joined node; a short loop at one node goes as well.
        let inner = nodes.find(a) == nodes.find(b) && (e.len() as f32) < 3.0 * stroke;
        if inner {
            extra.push((nodes.find(a), e.path.clone()));
        }
        !inner
    });
    for e in &mut g.edges {
        for end in &mut e.ends {
            if let End::Node(a) = end {
                *a = nodes.find(*a);
            }
        }
    }
    for a in 0..g.nodes.len() {
        let r = nodes.find(a);
        if r != a {
            let p = std::mem::take(&mut g.nodes[a]);
            g.nodes[r].extend(p);
        }
    }
    for (r, p) in extra {
        g.nodes[r].extend(p);
    }
    g.dissolve();
    g
}

/// Median depth along an edge, px: half of its stroke width and half a pixel.
fn middle_depth(e: &Edge, depth: &[f32], w: usize) -> f32 {
    let mut d: Vec<f32> = e
        .path
        .iter()
        .map(|(x, y)| depth[*y as usize * w + *x as usize])
        .collect();
    d.sort_by(f32::total_cmp);
    d.get(d.len() / 2).copied().unwrap_or(0.0)
}

type FoundCrossing = (Crossing, Vec<usize>);

/// Joins the edges that meet at nodes. At a node of four edges that continue straight in pairs,
/// two wires cross.
fn connect(
    g: &Graph,
    depth: &[f32],
    w: usize,
    stroke: f32,
    choices: &[CrossingChoice],
) -> (Groups, Vec<FoundCrossing>) {
    let mut groups = Groups::new(g.edges.len());
    // Per node the edges with the pixel some way along, for the direction.
    let mut at_node: Vec<Vec<(usize, Point)>> = vec![Vec::new(); g.nodes.len()];
    let reach = (5.0 * stroke) as usize;
    for (i, e) in g.edges.iter().enumerate() {
        for (k, end) in e.ends.iter().enumerate() {
            if let End::Node(n) = end {
                let j = reach.min(e.len() - 1);
                let p = if k == 0 {
                    e.path[j]
                } else {
                    e.path[e.len() - 1 - j]
                };
                at_node[*n].push((i, px(p)));
            }
        }
    }
    // Every decision of the user belongs to the one crossing nearest to it.
    let limit = 0.03 * w.max(depth.len() / w.max(1)) as f32;
    let mut choice_of: BTreeMap<usize, &CrossingChoice> = BTreeMap::new();
    for x in choices {
        let nearest = (0..at_node.len())
            .filter(|n| at_node[*n].len() >= 4)
            .map(|n| (n, x.at.distance(middle(&g.nodes[n]))))
            .filter(|(_, d)| *d <= limit)
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((n, _)) = nearest {
            choice_of.insert(n, x);
        }
    }
    let mut crossings = Vec::new();
    for (n, around) in at_node.iter().enumerate() {
        let c = middle(&g.nodes[n]);
        let straight = |a: Point, b: Point| straight(c, a, b);
        let mut pairs = None;
        if around.len() == 4 {
            pairs = [(1, 2, 3), (2, 1, 3), (3, 1, 2)]
                .into_iter()
                .map(|(a, b, d)| {
                    let q =
                        straight(around[0].1, around[a].1).min(straight(around[b].1, around[d].1));
                    (q, a, b, d)
                })
                .max_by(|a, b| a.0.total_cmp(&b.0))
                .filter(|p| p.0 > 0.8);
        }
        let dot_depth = g.nodes[n]
            .iter()
            .map(|(x, y)| depth[*y as usize * w + *x as usize])
            .fold(0.0, f32::max);
        // Two plain strokes that cross are 0.7 stroke widths deep in the middle, 1.4 times the
        // depth of one stroke; a dot is at least twice as deep. The pen is not the same
        // everywhere, so the strokes that meet here are the measure (typical one).
        let mut strokes: Vec<f32> = around
            .iter()
            .map(|e| middle_depth(&g.edges[e.0], depth, w))
            .collect();
        strokes.sort_by(f32::total_cmp);
        let typical = strokes.get(strokes.len() / 2).copied().unwrap_or(0.0);
        let dot = dot_depth > 1.95 * typical.max(0.4 * stroke) + 0.5;
        let choice = choice_of.get(&n).copied();
        let connected = match (choice, pairs) {
            (_, None) => true,
            (Some(x), _) => x.connected,
            (None, _) => dot,
        };
        match pairs {
            Some((_, a, b, d)) if !connected => {
                groups.join(around[0].0, around[a].0);
                groups.join(around[b].0, around[d].0);
            }
            _ => around.iter().for_each(|e| groups.join(around[0].0, e.0)),
        }
        // More than four strokes, or four that do not continue straight, are connected, but
        // the user should look.
        if around.len() >= 4 {
            crossings.push((
                Crossing {
                    at: c,
                    connected,
                    dot,
                    decided: pairs.is_some() && choice.is_some(),
                },
                around.iter().map(|e| e.0).collect(),
            ));
        }
    }
    (groups, crossings)
}

/// The nearest edge of every ink pixel, along the ink.
fn nearest_edge(g: &Graph, mask: &Mask) -> Vec<u32> {
    let w = mask.w;
    let mut of = vec![u32::MAX; mask.px.len()];
    let mut queue = VecDeque::new();
    for (i, e) in g.edges.iter().enumerate() {
        for &(x, y) in &e.path {
            let p = y as usize * w + x as usize;
            of[p] = i as u32;
            queue.push_back(p);
        }
    }
    while let Some(p) = queue.pop_front() {
        let (x, y) = ((p % w) as i32, (p / w) as i32);
        for dy in -1..=1 {
            for dx in -1..=1 {
                if mask.at(x + dx, y + dy) {
                    let q = (y + dy) as usize * w + (x + dx) as usize;
                    if of[q] == u32::MAX {
                        of[q] = of[p];
                        queue.push_back(q);
                    }
                }
            }
        }
    }
    of
}

/// The centre line of edge `i` with the middle of its nodes, thinned out for display.
fn outline(g: &Graph, i: usize) -> Vec<Point> {
    let e = &g.edges[i];
    let node = |end: End| match end {
        End::Node(n) if !g.nodes[n].is_empty() => Some(px(g.nodes[n][g.nodes[n].len() / 2])),
        _ => None,
    };
    let step = 4;
    let mut line: Vec<Point> = node(e.ends[0]).into_iter().collect();
    line.extend(e.path.iter().step_by(step).map(|p| px(*p)));
    line.push(px(e.path[e.len() - 1]));
    line.extend(node(e.ends[1]));
    line
}

impl Work<'_> {
    /// Where the wires meet the part boxes: runs of ink along the outside of a box, with the
    /// group of the wire.
    fn contacts(&mut self) -> Vec<(Contact, usize)> {
        let (w, h) = (self.mask.w as i32, self.mask.h as i32);
        let mut out: Vec<(Contact, usize)> = Vec::new();
        for (part, b) in self.boxes.iter().enumerate() {
            // A box may reach far over the edge of the picture.
            let within = |v: f32, n: i32| v.round().clamp(-1.0, n as f32 + 1.0) as i32;
            let (x0, x1) = (within(b.x0, w), within(b.x1, w));
            let (y0, y1) = (within(b.y0, h), within(b.y1, h));
            if x1 < 0 || y1 < 0 || x0 > w || y0 > h || x1 <= x0 || y1 <= y0 {
                continue;
            }
            // The ring of pixels around the box in order. The mask starts right outside of the
            // box, so a wire that enters it has ink there; one more pixel for rounding.
            let mut ring: Vec<(i32, i32)> = Vec::new();
            ring.extend((x0..x1).map(|x| (x, y0 - 1)));
            ring.extend((y0..y1).map(|y| (x1, y)));
            ring.extend((x0..x1).rev().map(|x| (x, y1)));
            ring.extend((y0..y1).rev().map(|y| (x0 - 1, y)));
            let n = ring.len();
            let side = |i: usize| {
                let (a, b) = ((x1 - x0) as usize, (y1 - y0) as usize);
                usize::from(i >= a) + usize::from(i >= a + b) + usize::from(i >= 2 * a + b)
            };
            let hit = |work: &mut Self, i: usize| {
                let (x, y) = ring[i];
                let (dx, dy) = [(0, -1), (1, 0), (0, 1), (-1, 0)][side(i)];
                (0..2).find_map(|s| {
                    let (a, b) = (x + s * dx, y + s * dy);
                    if !work.mask.at(a, b) {
                        return None;
                    }
                    let e = work.edge_of[(b * w + a) as usize];
                    (e != u32::MAX).then(|| work.groups.find(e as usize))
                })
            };
            let hits: Vec<Option<usize>> = (0..n).map(|i| hit(self, i)).collect();
            // Start at a gap, so that a run over the first corner stays one.
            let Some(start) = (0..n).find(|&i| hits[i].is_none()) else {
                continue;
            };
            let mut run: Option<(usize, usize, usize)> = None; // group, first, last (offsets)
            let skip = self.stroke.ceil() as usize;
            let mut runs = Vec::new();
            for o in 0..n {
                match (hits[(start + o) % n], run) {
                    (Some(g), Some((rg, a, l))) if g == rg && o - l <= skip => {
                        run = Some((g, a, o));
                    }
                    (Some(g), r) => {
                        runs.extend(r);
                        run = Some((g, o, o));
                    }
                    (None, _) => {}
                }
            }
            runs.extend(run);
            let before = out.len();
            for (g, a, l) in runs {
                // The middle of the run; a wire along the edge of the box gives a long one.
                let (x, y) = ring[(start + (a + l) / 2) % n];
                let at = Point::new(
                    (x as f32 + 0.5).clamp(b.x0, b.x1),
                    (y as f32 + 0.5).clamp(b.y0, b.y1),
                );
                out.push((Contact { part, at }, g));
            }
            // A wire that ends a stroke width before the box, at a box drawn a little too small.
            for i in 0..self.graph.edges.len() {
                let e = &self.graph.edges[i];
                let tips = [(e.ends[0], e.path[0]), (e.ends[1], e.path[e.len() - 1])];
                for (end, tip) in tips {
                    // An end that lies at another box belongs to that one.
                    let taken = |tip: Point| {
                        let others = self.boxes.iter().enumerate();
                        others
                            .filter(|(k, o)| *k != part && o.width() > 0.0 && o.height() > 0.0)
                            .any(|(_, o)| o.distance(tip) <= 1.5)
                    };
                    let near = b.distance(px(tip)) <= close(self.stroke);
                    if end == End::Free && near && !taken(px(tip)) {
                        let g = self.groups.find(i);
                        if out[before..].iter().all(|(_, o)| *o != g) {
                            let at = Point::new(
                                px(tip).x.clamp(b.x0, b.x1),
                                px(tip).y.clamp(b.y0, b.y1),
                            );
                            out.push((Contact { part, at }, g));
                        }
                    }
                }
            }
        }
        out
    }

    /// Loose ends with something in front of them.
    fn gaps(&mut self, nets: &[Net], net_of: &BTreeMap<usize, usize>) -> Vec<Gap> {
        let long = self.mask.w.max(self.mask.h) as f32;
        let reach = (8.0 * self.stroke).clamp(0.015 * long, 0.05 * long);
        let mut out: Vec<Gap> = Vec::new();
        for i in 0..self.graph.edges.len() {
            let group = self.groups.find(i);
            let e = self.graph.edges[i].clone();
            for (k, end) in e.ends.iter().enumerate() {
                if *end != End::Free {
                    continue;
                }
                let tip = if k == 0 {
                    e.path[0]
                } else {
                    e.path[e.len() - 1]
                };
                let back = (3.0 * self.stroke) as usize;
                let j = back.min(e.len() - 1);
                let inner = if k == 0 {
                    e.path[j]
                } else {
                    e.path[e.len() - 1 - j]
                };
                let (t, q) = (px(tip), px(inner));
                let dir = (t.x - q.x, t.y - q.y);
                let len = dir.0.hypot(dir.1);
                // Ends at a box are contacts, dots have no direction.
                if len < 1.0
                    || self
                        .boxes
                        .iter()
                        .any(|b| b.distance(t) <= close(self.stroke))
                {
                    continue;
                }
                let ahead = |p: Point| {
                    let v = (p.x - t.x, p.y - t.y);
                    let d = v.0.hypot(v.1);
                    d > 0.0 && (v.0 * dir.0 + v.1 * dir.1) / (d * len) > 0.7
                };
                let own = net_of.get(&group).copied();
                let mut best: Option<(f32, Point, GapTo)> = None;
                let mut offer = |d: f32, p: Point, to: GapTo| {
                    if d <= reach && best.is_none_or(|b| d < b.0) {
                        best = Some((d, p, to));
                    }
                };
                for (part, b) in self.boxes.iter().enumerate() {
                    let p = Point::new(t.x.clamp(b.x0, b.x1), t.y.clamp(b.y0, b.y1));
                    if ahead(p) {
                        offer(p.distance(t), p, GapTo::Part(part));
                    }
                }
                let r = reach.ceil() as i32;
                for y in tip.1 - r..=tip.1 + r {
                    for x in tip.0 - r..=tip.0 + r {
                        if !self.mask.at(x, y) {
                            continue;
                        }
                        let other = self.edge_of[y as usize * self.mask.w + x as usize];
                        if other == u32::MAX {
                            continue;
                        }
                        let g = self.groups.find(other as usize);
                        if let Some(&n) = net_of.get(&g).filter(|_| g != group) {
                            if ahead(px((x, y))) {
                                offer(px((x, y)).distance(t), px((x, y)), GapTo::Net(n));
                            }
                        }
                    }
                }
                let Some((_, to, target)) = best else {
                    continue;
                };
                // `None`: a stroke without a contact of its own (a wire broken twice).
                if let Some(net) = own {
                    out.push(Gap {
                        net,
                        from: t,
                        to,
                        target,
                    });
                }
            }
        }
        // Two ends that face each other are one gap.
        let mut kept: Vec<Gap> = Vec::new();
        for g in out {
            let twin = |o: &Gap| {
                o.target == GapTo::Net(g.net)
                    && g.target == GapTo::Net(o.net)
                    && o.from.distance(g.to) <= 3.0 * self.stroke
            };
            // A loose end next to a part that the same net already reaches is no question.
            let known = matches!(g.target, GapTo::Part(p)
                if nets[g.net].contacts.iter().any(|c| c.part == p && c.at.distance(g.to) <= reach));
            if !known && !kept.iter().any(twin) {
                kept.push(g);
            }
        }
        kept
    }
}

/// Boxes that touch or overlap with ink in between: the wire is too short to stay outside of
/// both. Only where no traced wire already joins the two there.
fn touching(
    boxes: &[Rect],
    ink: &Mask,
    contacts: &[(Contact, usize)],
    stroke: f32,
) -> Vec<Vec<Contact>> {
    let grow = stroke.max(2.0);
    let mut out = Vec::new();
    for (i, a) in boxes.iter().enumerate() {
        for (j, b) in boxes.iter().enumerate().skip(i + 1) {
            let r = Rect::new(
                a.x0.max(b.x0) - grow,
                a.y0.max(b.y0) - grow,
                a.x1.min(b.x1) + grow,
                a.y1.min(b.y1) + grow,
            );
            if r.x0 >= r.x1 || r.y0 >= r.y1 {
                continue;
            }
            // One box inside the other is a mistake of the recogniser, not a wire.
            let (small, area) = if a.width() * a.height() < b.width() * b.height() {
                (a, a.width() * a.height())
            } else {
                (b, b.width() * b.height())
            };
            let shared = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.0)
                * (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0.0);
            if small.width() <= 0.0 || shared > 0.3 * area {
                continue;
            }
            let near = |part: usize| {
                contacts
                    .iter()
                    .filter(move |(c, _)| c.part == part)
                    .filter(|(c, _)| r.distance(c.at) <= grow)
                    .map(|c| c.1)
                    .collect::<Vec<_>>()
            };
            let (na, nb) = (near(i), near(j));
            if na.iter().any(|g| nb.contains(g)) {
                continue;
            }
            // Ink that runs through the strip from one side to the other, not along it.
            let across_x = (b.center().x - a.center().x).abs() / (a.width() + b.width()).max(1.0)
                > (b.center().y - a.center().y).abs() / (a.height() + b.height()).max(1.0);
            let hits: Vec<Point> = pixels(&r, ink.w, ink.h)
                .filter(|(x, y)| ink.px[y * ink.w + x])
                .map(|(x, y)| px((x as i32, y as i32)))
                .collect();
            let (size, strip) = if across_x {
                (r.x1 - r.x0, span(hits.iter().map(|p| p.x)))
            } else {
                (r.y1 - r.y0, span(hits.iter().map(|p| p.y)))
            };
            if hits.is_empty() || strip < 0.8 * size {
                continue;
            }
            let n = hits.len() as f32;
            let at = Point::new(
                hits.iter().map(|p| p.x).sum::<f32>() / n,
                hits.iter().map(|p| p.y).sum::<f32>() / n,
            );
            out.push(vec![Contact { part: i, at }, Contact { part: j, at }]);
        }
    }
    out
}

fn span(v: impl Iterator<Item = f32>) -> f32 {
    let (lo, hi) = v.fold((f32::MAX, f32::MIN), |(a, b), x| (a.min(x), b.max(x)));
    hi - lo + 1.0
}
