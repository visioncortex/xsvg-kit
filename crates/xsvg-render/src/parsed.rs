//! The held parse (docs/Queries.md §2.2): the document's serialized text and
//! the core's [`ParsedDocument`] over it, kept until the document changes,
//! so every question chrome asks between two changes is answered from one
//! parse. The core's queries (`resolved`, `theme`, `text_style`, `blocks`,
//! `run_support`) are the compiler's own rules, asked of its own parse — the
//! editor cannot disagree with the renderer about them.
//!
//! A parse borrows its text, so holding both is self-referential; this is
//! the small owner/dependent cell `self_cell` would generate, written out.

use std::collections::HashMap;

use xsvg_core::ParsedDocument;
use xsvg_dom::{NodeId, Serialized};

pub struct ParsedSource {
    // Field order is drop order: the parse goes before the text it borrows.
    parsed: ParsedDocument<'static>,
    offsets: HashMap<NodeId, usize>,
    // Owns the immutable heap buffer borrowed by parsed.
    source: Serialized,
    pub(crate) scope: Option<NodeId>,
}

impl ParsedSource {
    pub fn new(source: Serialized) -> Result<Self, String> {
        // SAFETY: moving the owner never moves the String's heap allocation.
        // Its buffer is immutable here, is dropped after the parse, and doc()
        // ties every borrow of the covariant ParsedDocument to this owner.
        let borrowed: &'static str = unsafe { &*(source.text.as_str() as *const str) };
        let parsed = ParsedDocument::new(borrowed)?;
        let offsets = source.starts.iter().map(|(at, id)| (*id, *at)).collect();
        Ok(Self {
            parsed,
            offsets,
            source,
            scope: None,
        })
    }

    /// Only this subtree is complete for node-specific authored queries.
    pub fn scope(&self) -> Option<NodeId> {
        self.scope
    }

    pub fn source(&self) -> &Serialized {
        &self.source
    }

    /// The parse, for as long as the holder is borrowed.
    pub fn doc<'s>(&'s self) -> &'s ParsedDocument<'s> {
        &self.parsed
    }

    /// A node's source byte offset (an element's start).
    pub fn offset_of(&self, id: NodeId) -> Option<usize> {
        self.offsets.get(&id).copied()
    }

    /// The node starting at a source byte offset.
    pub fn node_at(&self, offset: usize) -> Option<NodeId> {
        self.source.starts.get(&offset).copied()
    }
}
