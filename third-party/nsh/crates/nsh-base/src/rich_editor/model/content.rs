//! Content expressions (`"paragraph+"`, `"heading (paragraph | list){2,}"`,
//! ...) compiled as ProseMirror's `content.ts` compiles them: parsed, turned
//! into an NFA, then into a DFA whose states are [`ContentMatch`]es. A
//! schema keeps the states of all its expressions in one table.

use std::{collections::HashMap, fmt, rc::Rc};

use super::{Fragment, NodeType, Schema, schema::NodeTypeData};

/// One DFA state: whether content may end here, and the type → state edges.
pub(crate) struct MatchState {
    pub(crate) valid_end: bool,
    pub(crate) next: Vec<(usize, usize)>,
}

/// A state of a content expression's automaton: where matching some content
/// against a node type's expression got to. Cheap to clone.
#[derive(Clone)]
pub struct ContentMatch {
    pub(crate) schema: Schema,
    pub(crate) state: usize,
}

impl PartialEq for ContentMatch {
    fn eq(&self, other: &Self) -> bool {
        self.state == other.state && self.schema == other.schema
    }
}

impl Eq for ContentMatch {}

impl fmt::Debug for ContentMatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self
            .data()
            .next
            .iter()
            .map(|&(t, _)| self.schema.0.nodes[t].name.as_str())
            .collect();
        write!(
            f,
            "ContentMatch({}{})",
            names.join(" | "),
            if self.valid_end() { " ." } else { "" }
        )
    }
}

impl ContentMatch {
    fn data(&self) -> &MatchState {
        &self.schema.0.matches[self.state]
    }

    fn at(&self, state: usize) -> ContentMatch {
        ContentMatch {
            schema: self.schema.clone(),
            state,
        }
    }

    fn ty(&self, index: usize) -> NodeType {
        NodeType {
            schema: self.schema.clone(),
            index,
        }
    }

    /// Whether content may end here.
    pub fn valid_end(&self) -> bool {
        self.data().valid_end
    }

    /// The state after a node of type `ty`, if one may come next.
    pub fn match_type(&self, ty: &NodeType) -> Option<ContentMatch> {
        if ty.schema != self.schema {
            return None;
        }
        self.data()
            .next
            .iter()
            .find(|&&(t, _)| t == ty.index)
            .map(|&(_, s)| self.at(s))
    }

    /// The state after the children `start..end` of `fragment`, if they
    /// match.
    pub fn match_fragment(
        &self,
        fragment: &Fragment,
        start: usize,
        end: usize,
    ) -> Option<ContentMatch> {
        let mut cur = self.clone();
        for i in start..end.min(fragment.child_count()) {
            cur = cur.match_type(fragment.child(i).ty())?;
        }
        Some(cur)
    }

    /// Whether what may come next is inline.
    pub fn inline_content(&self) -> bool {
        self.data()
            .next
            .first()
            .is_some_and(|&(t, _)| !self.schema.0.nodes[t].is_block)
    }

    /// The first type that may come next and can be generated (not text,
    /// no required attributes).
    pub fn default_type(&self) -> Option<NodeType> {
        self.data().next.iter().find_map(|&(t, _)| {
            let d = &self.schema.0.nodes[t];
            (!(d.is_text || d.has_required_attrs)).then(|| self.ty(t))
        })
    }

    /// Whether this state and `other` share a type that may come next.
    pub fn compatible(&self, other: &ContentMatch) -> bool {
        self.schema == other.schema
            && self
                .data()
                .next
                .iter()
                .any(|&(a, _)| other.data().next.iter().any(|&(b, _)| a == b))
    }

    /// The number of edges out of this state.
    pub fn edge_count(&self) -> usize {
        self.data().next.len()
    }

    /// The `i`th edge: a type and the state after it.
    pub fn edge(&self, i: usize) -> (NodeType, ContentMatch) {
        let (t, s) = self.data().next[i];
        (self.ty(t), self.at(s))
    }

    /// The nodes to insert before the children of `after` from `start` on
    /// so that they match (and, with `to_end`, end the content validly);
    /// none when no generatable nodes do it.
    pub fn fill_before(&self, after: &Fragment, to_end: bool, start: usize) -> Option<Fragment> {
        self.fill_before_in(after, to_end, start, &mut Vec::new())
    }

    /// [`Self::fill_before`] inside the empty nodes of the types `filling`:
    /// one of those again would need itself without end.
    pub(crate) fn fill_before_in(
        &self,
        after: &Fragment,
        to_end: bool,
        start: usize,
        filling: &mut Vec<usize>,
    ) -> Option<Fragment> {
        let mut seen = vec![self.state];
        let mut types = Vec::new();
        if let Some(filled) = self.filled(after, to_end, start, &types, filling) {
            return Some(filled);
        }
        // Depth first over the states, each with its next edge: on a stack
        // of its own, as `paragraph{1000}` is a thousand states deep.
        let mut path = vec![(self.state, 0)];
        while let Some((state, edge)) = path.last_mut() {
            let Some(&(t, next)) = self.schema.0.matches[*state].next.get(*edge) else {
                path.pop();
                types.pop();
                continue;
            };
            *edge += 1;
            let d = &self.schema.0.nodes[t];
            if d.is_text || d.has_required_attrs || seen.contains(&next) {
                continue;
            }
            seen.push(next);
            types.push(t);
            if let Some(filled) = self.at(next).filled(after, to_end, start, &types, filling) {
                return Some(filled);
            }
            path.push((next, 0));
        }
        None
    }

    /// Nodes of `types`, which lead here, when `after` matches from here.
    fn filled(
        &self,
        after: &Fragment,
        to_end: bool,
        start: usize,
        types: &[usize],
        filling: &mut Vec<usize>,
    ) -> Option<Fragment> {
        if let Some(finished) = self.match_fragment(after, start, after.child_count())
            && (!to_end || finished.valid_end())
        {
            let nodes: Option<Vec<_>> = types
                .iter()
                .map(|&t| {
                    if filling.contains(&t) {
                        return None;
                    }
                    filling.push(t);
                    let empty = Fragment::empty();
                    let node = self.ty(t).create_and_fill_in(None, empty, vec![], filling);
                    filling.pop();
                    node
                })
                .collect();
            return nodes.map(Fragment::from);
        }
        None
    }

    /// The wrapper types (outermost first) a node of type `target` needs to
    /// be placed here; empty when it fits as it is, none when no wrapping
    /// does it.
    pub fn find_wrapping(&self, target: &NodeType) -> Option<Vec<NodeType>> {
        struct Active {
            state: usize,
            ty: Option<usize>,
            via: Option<usize>,
        }
        let nodes = &self.schema.0.nodes;
        let mut seen = vec![false; nodes.len()];
        let mut active = vec![Active {
            state: self.state,
            ty: None,
            via: None,
        }];
        let mut i = 0;
        while i < active.len() {
            let current = &active[i];
            let m = self.at(current.state);
            if m.match_type(target).is_some() {
                let mut result = Vec::new();
                let mut obj = i;
                while let Some(t) = active[obj].ty {
                    result.push(self.ty(t));
                    obj = active[obj].via.unwrap_or(0);
                }
                result.reverse();
                return Some(result);
            }
            let current_has_type = current.ty.is_some();
            for &(t, next) in &m.data().next {
                let d = &nodes[t];
                let valid_end = self.schema.0.matches[next].valid_end;
                if d.content != 0
                    && !d.has_required_attrs
                    && !seen[t]
                    && (!current_has_type || valid_end)
                {
                    active.push(Active {
                        state: d.content,
                        ty: Some(t),
                        via: Some(i),
                    });
                    seen[t] = true;
                }
            }
            i += 1;
        }
        None
    }
}

/// How deep an expression nests, by parentheses and quantifiers (`(a+)?`):
/// it is read and compiled recursively.
const MAX_NESTING: usize = 64;

/// The largest number in a `{min,max}`: each repeat is compiled on its own.
const MAX_REPEAT: usize = 1000;

/// The most states of an expression's NFA: a `+` compiles what it repeats
/// twice, so each one nested or repeated (`a++`) doubles it.
const MAX_NFA_STATES: usize = 4096;

/// The most edges of an expression's NFA (a group is an edge per type).
const MAX_NFA_EDGES: usize = 1 << 17;

/// The most states of an expression's DFA, which can have one for every set
/// of the NFA's.
const MAX_DFA_STATES: usize = 4096;

#[derive(Debug)]
enum Expr {
    Choice(Vec<Expr>),
    Seq(Vec<Expr>),
    Plus(Box<Expr>),
    Star(Box<Expr>),
    Opt(Box<Expr>),
    Range(Box<Expr>, usize, Option<usize>),
    Name(usize),
}

struct Stream<'a> {
    tokens: Vec<String>,
    pos: usize,
    /// The parentheses open here.
    open: usize,
    /// How deep the expression read last nests.
    height: usize,
    inline: Option<bool>,
    types: &'a [NodeTypeData],
    names: &'a HashMap<String, usize>,
}

fn tokenize(s: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = s.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c.is_alphanumeric() || c == '_' {
            let mut word = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_alphanumeric() || c == '_' {
                    word.push(c);
                    chars.next();
                } else {
                    break;
                }
            }
            tokens.push(word);
        } else {
            tokens.push(c.to_string());
            chars.next();
        }
    }
    tokens
}

fn is_word(token: &str) -> bool {
    token.chars().all(|c| c.is_alphanumeric() || c == '_')
}

impl Stream<'_> {
    fn next(&self) -> Option<&str> {
        self.tokens.get(self.pos).map(String::as_str)
    }

    fn eat(&mut self, tok: &str) -> bool {
        if self.next() == Some(tok) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn parse_expr(&mut self) -> Result<Expr, String> {
        let mut exprs = vec![self.parse_seq()?];
        let mut height = self.height;
        while self.eat("|") {
            exprs.push(self.parse_seq()?);
            height = height.max(self.height);
        }
        self.height = height;
        Ok(if exprs.len() == 1 {
            exprs.pop().unwrap()
        } else {
            Expr::Choice(exprs)
        })
    }

    fn parse_seq(&mut self) -> Result<Expr, String> {
        let mut exprs = Vec::new();
        let mut height = 0;
        loop {
            exprs.push(self.parse_subscript()?);
            height = height.max(self.height);
            match self.next() {
                Some(t) if t != ")" && t != "|" => {}
                _ => break,
            }
        }
        self.height = height;
        Ok(if exprs.len() == 1 {
            exprs.pop().unwrap()
        } else {
            Expr::Seq(exprs)
        })
    }

    fn parse_subscript(&mut self) -> Result<Expr, String> {
        let mut expr = self.parse_atom()?;
        loop {
            if self.eat("+") {
                expr = Expr::Plus(Box::new(expr));
            } else if self.eat("*") {
                expr = Expr::Star(Box::new(expr));
            } else if self.eat("?") {
                expr = Expr::Opt(Box::new(expr));
            } else if self.eat("{") {
                expr = self.parse_range(expr)?;
            } else {
                return Ok(expr);
            }
            self.height = nest(self.height)?;
        }
    }

    fn parse_num(&mut self) -> Result<usize, String> {
        let tok = self.next().unwrap_or("");
        let n = tok
            .parse::<usize>()
            .map_err(|_| format!("Expected number, got '{tok}'"))?;
        if n > MAX_REPEAT {
            return Err(format!("Range bound {n} above {MAX_REPEAT}"));
        }
        self.pos += 1;
        Ok(n)
    }

    fn parse_range(&mut self, expr: Expr) -> Result<Expr, String> {
        let min = self.parse_num()?;
        let mut max = Some(min);
        if self.eat(",") {
            max = if self.next() != Some("}") {
                Some(self.parse_num()?)
            } else {
                None
            };
        }
        if !self.eat("}") {
            return Err("Unclosed braced range".into());
        }
        if max.is_some_and(|m| m < min) {
            return Err(format!("Range maximum below its minimum ({min}, {max:?})"));
        }
        Ok(Expr::Range(Box::new(expr), min, max))
    }

    fn resolve_name(&self, name: &str) -> Result<Vec<usize>, String> {
        if let Some(&i) = self.names.get(name) {
            return Ok(vec![i]);
        }
        let found: Vec<usize> = self
            .types
            .iter()
            .enumerate()
            .filter(|(_, t)| t.groups.iter().any(|g| g == name))
            .map(|(i, _)| i)
            .collect();
        if found.is_empty() {
            return Err(format!("No node type or group '{name}' found"));
        }
        Ok(found)
    }

    fn parse_atom(&mut self) -> Result<Expr, String> {
        if self.eat("(") {
            self.open = nest(self.open)?;
            let expr = self.parse_expr()?;
            if !self.eat(")") {
                return Err("Missing closing paren".into());
            }
            self.open -= 1;
            self.height = nest(self.height)?;
            return Ok(expr);
        }
        let Some(tok) = self.next().filter(|t| is_word(t)).map(str::to_owned) else {
            return Err(format!("Unexpected token '{}'", self.next().unwrap_or("")));
        };
        let mut exprs = Vec::new();
        for ty in self.resolve_name(&tok)? {
            let inline = !self.types[ty].is_block;
            match self.inline {
                None => self.inline = Some(inline),
                Some(i) if i != inline => return Err("Mixing inline and block content".into()),
                _ => {}
            }
            exprs.push(Expr::Name(ty));
        }
        self.pos += 1;
        self.height = 0;
        Ok(if exprs.len() == 1 {
            exprs.pop().unwrap()
        } else {
            Expr::Choice(exprs)
        })
    }
}

/// A level deeper than `depth`, up to [`MAX_NESTING`].
fn nest(depth: usize) -> Result<usize, String> {
    if depth == MAX_NESTING {
        return Err(format!("Nested deeper than {MAX_NESTING} levels"));
    }
    Ok(depth + 1)
}

#[derive(Clone, Copy)]
struct Edge {
    term: Option<usize>,
    to: Option<usize>,
}

/// An edge by its state and index, whose target is connected later.
type EdgeRef = (usize, usize);

struct Nfa {
    states: Vec<Vec<Edge>>,
    edges: usize,
}

impl Nfa {
    fn node(&mut self) -> usize {
        self.states.push(Vec::new());
        self.states.len() - 1
    }

    fn edge(&mut self, from: usize, to: Option<usize>, term: Option<usize>) -> EdgeRef {
        self.edges += 1;
        self.states[from].push(Edge { term, to });
        (from, self.states[from].len() - 1)
    }

    fn connect(&mut self, edges: &[EdgeRef], to: usize) {
        for &(s, e) in edges {
            self.states[s][e].to = Some(to);
        }
    }

    fn compile(&mut self, expr: &Expr, from: usize) -> Result<Vec<EdgeRef>, String> {
        if self.states.len() > MAX_NFA_STATES || self.edges > MAX_NFA_EDGES {
            return Err("Content expression too large".into());
        }
        Ok(match expr {
            Expr::Choice(exprs) => {
                let mut out = Vec::new();
                for e in exprs {
                    out.extend(self.compile(e, from)?);
                }
                out
            }
            Expr::Seq(exprs) => {
                let mut from = from;
                for (i, e) in exprs.iter().enumerate() {
                    let next = self.compile(e, from)?;
                    if i == exprs.len() - 1 {
                        return Ok(next);
                    }
                    from = self.node();
                    self.connect(&next, from);
                }
                Vec::new()
            }
            Expr::Star(e) => {
                let lp = self.node();
                self.edge(from, Some(lp), None);
                let inner = self.compile(e, lp)?;
                self.connect(&inner, lp);
                vec![self.edge(lp, None, None)]
            }
            Expr::Plus(e) => {
                let lp = self.node();
                let first = self.compile(e, from)?;
                self.connect(&first, lp);
                let inner = self.compile(e, lp)?;
                self.connect(&inner, lp);
                vec![self.edge(lp, None, None)]
            }
            Expr::Opt(e) => {
                let mut out = vec![self.edge(from, None, None)];
                out.extend(self.compile(e, from)?);
                out
            }
            Expr::Range(e, min, max) => {
                let mut cur = from;
                for _ in 0..*min {
                    let next = self.node();
                    let edges = self.compile(e, cur)?;
                    self.connect(&edges, next);
                    cur = next;
                }
                match max {
                    None => {
                        let edges = self.compile(e, cur)?;
                        self.connect(&edges, cur);
                    }
                    Some(max) => {
                        for _ in *min..*max {
                            let next = self.node();
                            self.edge(cur, Some(next), None);
                            let edges = self.compile(e, cur)?;
                            self.connect(&edges, next);
                            cur = next;
                        }
                    }
                }
                vec![self.edge(cur, None, None)]
            }
            Expr::Name(t) => vec![self.edge(from, None, Some(*t))],
        })
    }

    /// The states reachable from `nodes` over null edges, sorted, and
    /// whether ProseMirror's `nullFrom` lists one twice: it does not look
    /// before following a state that only leads on, which is not listed.
    fn null_from(&self, nodes: Vec<usize>) -> (Vec<usize>, bool) {
        let mut seen = vec![false; self.states.len()];
        let mut result = Vec::new();
        let mut twice = false;
        // Taken from the end, so in the order a recursion visits them.
        let mut open = nodes;
        while let Some(mut node) = open.pop() {
            let mut led = false;
            while let [
                Edge {
                    term: None,
                    to: Some(to),
                },
            ] = self.states[node][..]
            {
                node = to;
                led = true;
            }
            if std::mem::replace(&mut seen[node], true) {
                twice |= led;
                continue;
            }
            result.push(node);
            let null = self.states[node].iter().rev().filter(|e| e.term.is_none());
            open.extend(null.filter_map(|e| e.to));
        }
        result.sort_unstable();
        (result, twice)
    }

    /// The types that may come next in the set `states`, in order, and the
    /// set each leads to.
    fn next_sets(&self, states: &[usize]) -> Vec<(usize, Vec<usize>)> {
        let mut out: Vec<(usize, Vec<usize>)> = Vec::new();
        for &node in states {
            for e in &self.states[node] {
                let (Some(term), Some(to)) = (e.term, e.to) else {
                    continue;
                };
                match out.iter_mut().find(|(t, _)| *t == term) {
                    Some((_, targets)) if targets.last() == Some(&to) => {}
                    Some((_, targets)) => targets.push(to),
                    None => out.push((term, vec![to])),
                }
            }
        }
        for (_, set) in &mut out {
            *set = self.null_from(std::mem::take(set)).0;
        }
        out
    }
}

/// Adds the DFA of `nfa` to `out_states`, returning its start state.
fn explore(nfa: &Nfa, out_states: &mut Vec<MatchState>) -> Result<usize, String> {
    let (start, twice) = nfa.null_from(vec![0]);
    let mut sets: Vec<Rc<[usize]>> = vec![start.into()];
    let mut labeled: HashMap<Rc<[usize]>, usize> = HashMap::new();
    // A start set listing a state twice is no other set's equal, so its
    // state is not come back to: what `a*{1,2} b` is filled with depends on
    // it.
    if !twice {
        labeled.insert(sets[0].clone(), 0);
    }
    // Every set's own edges first, by the order the sets are found in.
    let mut edges: Vec<Vec<(usize, usize)>> = Vec::new();
    while let Some(states) = sets.get(edges.len()).cloned() {
        let mut next = Vec::new();
        for (term, set) in nfa.next_sets(&states) {
            let index = match labeled.get(&set[..]) {
                Some(&index) => index,
                None if sets.len() == MAX_DFA_STATES => {
                    return Err("Content expression too large".into());
                }
                None => {
                    let set: Rc<[usize]> = set.into();
                    sets.push(set.clone());
                    labeled.insert(set, sets.len() - 1);
                    sets.len() - 1
                }
            };
            next.push((term, index));
        }
        edges.push(next);
    }

    // Then the states in depth-first order, as ProseMirror makes them.
    let accept = nfa.states.len() - 1;
    let first = out_states.len();
    let mut placed: Vec<Option<usize>> = vec![None; sets.len()];
    let mut order = Vec::with_capacity(sets.len());
    let mut open = vec![0];
    while let Some(set) = open.pop() {
        if placed[set].is_none() {
            placed[set] = Some(first + order.len());
            order.push(set);
            open.extend(edges[set].iter().rev().map(|&(_, to)| to));
        }
    }
    out_states.extend(order.into_iter().map(|set| {
        MatchState {
            valid_end: sets[set].contains(&accept),
            next: edges[set]
                .iter()
                .filter_map(|&(term, to)| Some((term, placed[to]?)))
                .collect(),
        }
    }));
    Ok(first)
}

/// Compiles `expr` into `matches`, returning its start state (0, the shared
/// empty match, for an empty expression).
pub(crate) fn compile(
    expr: &str,
    types: &[NodeTypeData],
    names: &HashMap<String, usize>,
    matches: &mut Vec<MatchState>,
) -> Result<usize, String> {
    let mut stream = Stream {
        tokens: tokenize(expr),
        pos: 0,
        open: 0,
        height: 0,
        inline: None,
        types,
        names,
    };
    if stream.tokens.is_empty() {
        return Ok(0);
    }
    let parsed = stream.parse_expr()?;
    if let Some(tok) = stream.next() {
        return Err(format!("Unexpected trailing text '{tok}'"));
    }
    let mut nfa = Nfa {
        states: vec![Vec::new()],
        edges: 0,
    };
    let edges = nfa.compile(&parsed, 0)?;
    let accept = nfa.node();
    nfa.connect(&edges, accept);

    let first = matches.len();
    let start = explore(&nfa, matches)?;

    // Dead ends: states that cannot end and lead on only through nodes that
    // cannot be generated, which no fill could ever complete.
    for state in &matches[first..] {
        if !state.valid_end
            && !state
                .next
                .iter()
                .any(|&(t, _)| !(types[t].is_text || types[t].has_required_attrs))
        {
            let nodes: Vec<&str> = state
                .next
                .iter()
                .map(|&(t, _)| types[t].name.as_str())
                .collect();
            return Err(format!(
                "Only non-generatable nodes ({}) in a required position",
                nodes.join(", ")
            ));
        }
    }
    Ok(start)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::rich_editor::model::{SchemaSpec, test_schema::*};

    fn expr_schema(content: &str) -> Result<Schema, crate::rich_editor::model::SchemaError> {
        SchemaSpec::from_json(&json!({
            "nodes": [
                ["doc", {"content": content}],
                ["paragraph", {"content": "text*", "group": "block"}],
                ["heading", {"content": "text*", "group": "block"}],
                ["hr", {"group": "block"}],
                ["image", {"inline": true, "group": "inline"}],
                ["text", {"group": "inline"}]
            ]
        }))
    }

    fn matches(content: &str, types: &str) -> bool {
        let s = expr_schema(content).unwrap();
        let nodes: Vec<Node> = types
            .split_whitespace()
            .map(|n| {
                if n == "text" {
                    t(&s, "x")
                } else {
                    s.node(n, None, Fragment::empty(), vec![]).unwrap()
                }
            })
            .collect();
        // Avoid joining adjacent texts: matching is per child.
        let frag = Fragment::from(nodes);
        s.top_node_type()
            .content_match()
            .match_fragment(&frag, 0, frag.child_count())
            .is_some_and(|m| m.valid_end())
    }

    use crate::rich_editor::model::Node;

    #[test]
    fn expressions() {
        assert!(matches("", ""));
        assert!(!matches("", "paragraph"));
        assert!(matches("paragraph", "paragraph"));
        assert!(!matches("paragraph", ""));
        assert!(matches("paragraph*", ""));
        assert!(matches("paragraph*", "paragraph paragraph paragraph"));
        assert!(!matches("paragraph+", ""));
        assert!(matches("paragraph+", "paragraph paragraph"));
        assert!(matches("paragraph?", "") && matches("paragraph?", "paragraph"));
        assert!(!matches("paragraph?", "paragraph paragraph"));
        assert!(matches("heading paragraph", "heading paragraph"));
        assert!(!matches("heading paragraph", "paragraph heading"));
        assert!(matches(
            "(heading | paragraph)+",
            "paragraph heading paragraph"
        ));
        assert!(matches("block+", "hr heading"));
        assert!(matches("heading block*", "heading hr paragraph"));
        assert!(!matches("heading block*", "hr"));
        assert!(matches("paragraph{2}", "paragraph paragraph"));
        assert!(!matches("paragraph{2}", "paragraph"));
        assert!(!matches("paragraph{2}", "paragraph paragraph paragraph"));
        assert!(matches("paragraph{1,3}", "paragraph paragraph paragraph"));
        assert!(!matches(
            "paragraph{1,3}",
            "paragraph paragraph paragraph paragraph"
        ));
        assert!(matches(
            "paragraph{2,}",
            "paragraph paragraph paragraph paragraph"
        ));
        assert!(!matches("paragraph{2,}", "paragraph"));
        assert!(matches(
            "(paragraph hr)* heading",
            "paragraph hr paragraph hr heading"
        ));
        assert!(matches("inline*", "text image text"));
    }

    #[test]
    fn expression_errors() {
        for bad in [
            "paragraph | image",
            "(paragraph",
            "paragraph{x}",
            "nothing",
            "paragraph )",
            "paragraph{3,1}",
        ] {
            assert!(expr_schema(bad).is_err(), "{bad}");
        }
    }

    /// What an expression is filled with depends on which sets of the NFA
    /// are states of their own, not only on what it matches.
    #[test]
    fn fills_follow_prosemirrors_states() {
        let filled = |content: &str| {
            let schema = expr_schema(content).unwrap();
            let doc = schema
                .top_node_type()
                .create_and_fill(None, Fragment::empty(), vec![])
                .unwrap();
            doc.content().to_string()
        };
        // The start lists a state twice, so the first `paragraph` leads on.
        assert_eq!(filled("paragraph*{1,2} hr"), "<paragraph, hr>");
        assert_eq!(filled("paragraph++ hr"), "<paragraph, paragraph, hr>");
        assert_eq!(filled("paragraph* hr"), "<hr>");
        assert_eq!(filled("paragraph+ hr"), "<paragraph, hr>");
    }

    #[test]
    fn a_type_that_needs_itself_is_not_filled() {
        let schema = SchemaSpec::from_json(&json!({
            "nodes": [
                ["doc", {"content": "a"}],
                ["a", {"content": "a"}],
                ["text", {}]
            ]
        }))
        .unwrap();
        let doc = schema.top_node_type();
        assert!(
            doc.create_and_fill(None, Fragment::empty(), vec![])
                .is_none()
        );
    }

    #[test]
    fn oversized_expressions_are_errors() {
        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(|| {
                let error = |content: &str| match expr_schema(content) {
                    Err(crate::rich_editor::model::SchemaError::ContentExpr {
                        message, ..
                    }) => message,
                    other => panic!("{:?}", other.map(|_| "a schema")),
                };
                let nested =
                    |depth: usize| format!("{}paragraph{}", "(".repeat(depth), ")".repeat(depth));
                assert!(error(&nested(100_000)).contains("Nested"));
                assert!(expr_schema(&nested(MAX_NESTING)).is_ok());
                assert!(error(&format!("paragraph{}", "+*".repeat(50_000))).contains("Nested"));
                assert!(error("paragraph{100000000}").contains("Range bound"));
                assert!(error("paragraph{1,100000000}").contains("Range bound"));
                assert!(error("paragraph{1000}{1000}").contains("too large"));
                // Each `+` around a sequence doubles it.
                let doubled = format!("{}hr{}", "(".repeat(30), " hr)+".repeat(30));
                assert!(error(&doubled).contains("too large"));
                // Its DFA remembers the last 21 blocks.
                let ambiguous = "(paragraph | hr)* hr (paragraph | hr){20}";
                assert!(error(ambiguous).contains("too large"));

                assert!(error(&format!("paragraph{}", "+".repeat(18))).contains("too large"));
                assert!(matches("paragraph+++", "paragraph paragraph"));
                // Nesting is how deep, not how many.
                assert!(expr_schema(&"(paragraph*)? ".repeat(100)).is_ok());

                // What the limits allow is no deeper than the stack.
                let long = expr_schema("paragraph{1000}").unwrap();
                let doc = long
                    .top_node_type()
                    .create_and_fill(None, Fragment::empty(), vec![])
                    .unwrap();
                assert_eq!(doc.child_count(), MAX_REPEAT);
                assert!(expr_schema("paragraph{0,1000}").is_ok());
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn fill_before_and_wrapping() {
        let s = schema();
        let doc_m = s.top_node_type().content_match();
        assert_eq!(
            doc_m
                .fill_before(&Fragment::empty(), true, 0)
                .unwrap()
                .to_string(),
            "<paragraph>"
        );
        // A list item needs a paragraph before a list.
        let li = s.node_type("list_item").unwrap().content_match();
        let list = n(
            &s,
            "bullet_list",
            vec![n(&s, "list_item", vec![p(&s, vec![])])],
        );
        let filled = li.fill_before(&Fragment::from(list), true, 0).unwrap();
        assert_eq!(filled.to_string(), "<paragraph>");
        // Nothing generatable fits text into a doc.
        assert!(
            doc_m
                .fill_before(&Fragment::from(t(&s, "x")), false, 0)
                .is_none()
        );

        let wrap = doc_m.find_wrapping(&s.text_type()).unwrap();
        assert_eq!(
            wrap.iter().map(|t| t.name()).collect::<Vec<_>>(),
            ["paragraph"]
        );
        let wrap = doc_m
            .find_wrapping(&s.node_type("list_item").unwrap())
            .unwrap();
        assert_eq!(
            wrap.iter().map(|t| t.name()).collect::<Vec<_>>(),
            ["bullet_list"]
        );
        assert_eq!(
            doc_m
                .find_wrapping(&s.node_type("paragraph").unwrap())
                .unwrap()
                .len(),
            0
        );
        let para = s.node_type("paragraph").unwrap().content_match();
        assert!(
            para.find_wrapping(&s.node_type("paragraph").unwrap())
                .is_none()
        );
        assert_eq!(doc_m.default_type().unwrap().name(), "paragraph");
    }
}
