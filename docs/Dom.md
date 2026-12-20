# The Retained DOM

**Status: normative** for the node model, identity, and the serialization contract the
render pipeline depends on. Crate: `xsvg-dom`.

The DOM is the **source of truth**. Text is a projection for two consumers: the
v1 compiler (fragment units addressed by byte offset) and export.

## 1. Node model

A generic, namespace-aware XML DOM of elements, text, comments and PIs. Nodes are
not typed; unknown content is preserved. Typed knowledge lives in facades (§6,
[Transactions.md](Transactions.md) §5).

```rust
new_key_type! { pub struct NodeKey; }        // slotmap, generational — ephemeral, per-process

pub struct NodeData {
    // NodeKind additionally has a `Document` variant: the synthetic document node,
    // reserved id (0,0) (Format.md §2). It always exists, holds prolog + root
    // element as children, and no op may create/remove/move it.
    pub id: NodeId,                          // stable identity (Format.md §2)
    pub parent: Option<NodeKey>,
    pub prev: Option<NodeKey>, pub next: Option<NodeKey>,
    pub first_child: Option<NodeKey>, pub last_child: Option<NodeKey>,
    pub kind: NodeKind,
}
pub enum NodeKind {
    Element { name: QName, attrs: Vec<Attr> },   // attrs in source order (see §1.2)
    Text(String), Comment(String), Pi { target: String, data: String },
}
pub struct QName { pub ns: Option<Atom>, pub prefix: Option<Atom>, pub local: Atom }
pub struct Attr  { pub name: QName, pub value: String }
```

- A stale `NodeKey` resolves to `None`. `NodeKey` never crosses a durable or wasm boundary; `NodeId` does
  (`Dom` maintains the bijection).
- **`Atom`** is a process-local interned symbol (u32). Atoms serialize as strings
  everywhere.

### 1.1 Identity

`NodeId = (site, seq)` per [Format.md](Format.md) §2. A node's id is the op id of its
`InsertNode`. The `Dom` maintains `id_attr_index: attr-id string → nodes in
document order`, matching the compiler's `resolve_ref` rule: **first in document
order wins**, including under moves.

### 1.2 Attributes and namespaces

Attribute **source order is preserved** and round-tripped. `xmlns`/`xmlns:*`
declarations are ordinary attributes *and* feed per-element namespace resolution.
Each `QName.ns` is the URI resolved at parse. Serialization re-emits declarations where they were declared and never
invents prefixes for content that did not change.

### 1.3 Text and whitespace

All text nodes, including whitespace-only nodes between elements, are stored
verbatim.

## 2. Parsing (import)

`xsvg_edit::import_xml(xml, &mut SiteClock) -> (Dom, Vec<Op>)` (in `xsvg-edit`)
uses roxmltree, with the same nesting guard as v1 (512). The returned pre-order
`InsertNode` stream is the document's first commit ([Format.md](Format.md) §12).

Namespace declarations (`xmlns`/`xmlns:*`) are reconstructed as ordinary
attributes, emitted before the other attributes.

roxmltree normalizations (see §5.2): entities resolved, CDATA merged
into text, doctype/xml-decl dropped, line endings normalized. Files using DTD
entities are flagged at import.

## 3. Reads

- `NodeRef<'a>` cursor API (parent/children/attrs/text).
- `by_id(NodeId)`.
- `attr_id(&str)` (document-order-first).
- `top_level_of(NodeId) -> NodeId`: walks to the direct child of root, which is the
  fragment unit.

## 4. Writes

None. Every mutation goes through `xsvg-edit` ops
([Transactions.md](Transactions.md)). The raw structural mutators (`raw_create` /
`raw_attach` / `raw_detach` / `raw_remove_subtree` / `raw_set_name` /
`raw_set_attr` / `raw_splice_text`) are `#[doc(hidden)]`, for `xsvg-edit`'s
total-apply ([Format.md](Format.md) §9.2) only; no other crate may call them.

## 5. Serialization

```rust
pub enum WhitespaceMode { Verbatim, Pretty }

pub struct Serialized {
    pub text: String,
    pub top_level: Vec<(NodeId, Range<usize>)>,   // byte span of each direct element child of root
    pub starts: HashMap<usize, NodeId>,           // element start byte → id, EVERY element
}

pub fn serialize(dom: &Dom, mode: WhitespaceMode) -> Serialized;
```

- `top_level` drives
  `compile_fragment_impl(text, span.start)`; `starts` backs the `NodeKeys` seam
  ([Rendering.md](Rendering.md) §2.1). Spans belong to one serialization: never
  stored, never shifted. Every flush re-serializes.
- **Inter-fragment whitespace convention (normative)**: in `Verbatim` mode the
  serializer emits **exactly `\n`** between the direct children of root and no other
  synthetic whitespace ([Rendering.md](Rendering.md) §6 depends on it).
- Normalizations:
  - double-quoted attributes;
  - minimal escaping (`& < > "`);
  - whitespace as char refs: CR in text as `&#13;`, and TAB/LF/CR in attribute
    values as `&#9;`/`&#10;`/`&#13;`;
  - self-closing form for empty elements.
- `Pretty` (export only): re-derives indentation for whitespace-only text nodes in
  element-content contexts; preserves text verbatim inside text-bearing elements
  (`text`, `tspan`, `textArea`, `x:textbox`, `x:p`, `x:li`, `x:td/th`, `title`,
  `desc`, `style`).

### 5.1 Fragment-unit mapping

The fragment unit is a *direct element child of root*; `Serialized.top_level`
lists them in document order. Non-element top-level nodes (comments,
whitespace text) belong to no fragment; the serializer keeps them stable between
their neighbors.

### 5.2 Losslessness contract (honest version)

Round-trip is not byte-identical. The contract:

1. **Model-lossless**: `parse(serialize(parse(f))) ≡ parse(f)` (structural equality
   ignoring `NodeId`: names, namespaces, attr order+values, text, comments, PIs).
2. **Compile parity**: keyed compiles of original and
   serialized text, with keys assigned by document order on each side, are
   **byte-equal** across the entire `fixtures/dataset/` corpus, sourcemap ON.
3. **Fragment-span parity**: for every reported top-level span,
   `compile_fragment_impl(text, span.start)` equals the corresponding slice of the full
   compile.

## 6. Facades

Facades are typed views over the generic DOM, e.g. `ConnectorRef<'a>`
(`from()/to()/route()`), `ArtboardRef`, `TextboxRef`. They parse on read, emit plain
ops on write (via a `Txn`), and are never a storage representation.
