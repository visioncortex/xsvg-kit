//! Bundle suite — `docs/Islands.md` §6, `docs/Testing.md` §5.
//!
//! A root document and the islands it links share one `.xsvgproj` (or one
//! store directory); each member is an ordinary store with its own history.

use xsvg_dom::{Dom, NodeId, RawName, RawNode, DOC_NODE};
use xsvg_edit::{apply_all, Op};
use xsvg_history::{Origin, Repo};
use xsvg_store::{decode_snapshot, doc_ref, CommitRecord, PersistBatch};
use xsvg_store_log::{AssetStore, Bundle, LogStore};

/// Root `<svg>` plus one child per call — `use_href` makes the child a link.
fn edit(repo: &mut Repo, use_href: Option<&str>) -> NodeId {
    let href = use_href.map(str::to_owned);
    repo.commit_with("edit", Origin::User, None, |dom, clock| {
        match dom.children(DOC_NODE).first().copied() {
            None => vec![Op::InsertNode {
                id: clock.mint(),
                parent: DOC_NODE,
                prev: None,
                payload: RawNode::Element {
                    name: RawName::local("svg"),
                    attrs: vec![],
                },
            }],
            Some(root) => vec![Op::InsertNode {
                id: clock.mint(),
                parent: root,
                prev: dom.children(root).last().copied(),
                payload: match &href {
                    Some(h) => RawNode::Element {
                        name: RawName::local("use"),
                        attrs: vec![(RawName::local("href"), h.clone())],
                    },
                    None => RawNode::Element {
                        name: RawName::local("rect"),
                        attrs: vec![],
                    },
                },
            }],
        }
    })
}

/// Just the newest commit — extending a document that is already stored.
fn tip_batch(repo: &Repo) -> PersistBatch {
    let tip = repo.head_commit().unwrap();
    PersistBatch {
        commits: vec![CommitRecord::from_commit(repo.history.commit(tip).unwrap())],
        ..Default::default()
    }
}

fn batch_of(repo: &Repo) -> PersistBatch {
    let tip = repo.head_commit().unwrap();
    let mut commits: Vec<CommitRecord> = repo
        .history
        .log(tip)
        .into_iter()
        .map(|c| CommitRecord::from_commit(repo.history.commit(c).unwrap()))
        .collect();
    commits.reverse();
    PersistBatch {
        commits,
        ..Default::default()
    }
}

fn materialize(store: &mut LogStore) -> Dom {
    let loaded = store.load().unwrap();
    let mut dom = match &loaded.snapshot {
        Some(s) => decode_snapshot(&s.state).unwrap(),
        None => Dom::new(),
    };
    for c in &loaded.commits {
        apply_all(&mut dom, &c.to_commit().unwrap().ops);
    }
    dom
}

/// A root that links one island holding one rect. Returns the island id.
fn seed(bundle: &mut Bundle) -> (u128, Repo, Repo) {
    let island = bundle.create_island().unwrap();
    let mut drawing = Repo::new(1);
    edit(&mut drawing, None);
    edit(&mut drawing, None);
    let is = bundle.island_mut(island).unwrap();
    is.append_batch(&batch_of(&drawing)).unwrap();
    is.publish().unwrap();

    let mut deck = Repo::new(1);
    edit(&mut deck, None);
    edit(&mut deck, Some(&doc_ref(island)));
    bundle.root_mut().append_batch(&batch_of(&deck)).unwrap();
    bundle.root_mut().publish().unwrap();
    (island, deck, drawing)
}

#[test]
fn an_island_is_a_document_with_its_own_history() {
    let dir = tempfile::tempdir().unwrap();
    let mut bundle = Bundle::open(dir.path()).unwrap();
    let (island, deck, drawing) = seed(&mut bundle);

    assert_ne!(
        bundle.island(island).unwrap().document_id(),
        bundle.document_id()
    );
    assert_eq!(
        bundle.island(island).unwrap().document_id(),
        island,
        "the id is the prefix"
    );
    assert_eq!(bundle.islands(), vec![island]);
    // independent histories, independent trees
    assert_eq!(
        materialize(bundle.island_mut(island).unwrap()).content_hash(true),
        drawing.dom.content_hash(true)
    );
    assert_eq!(
        materialize(bundle.root_mut()).content_hash(true),
        deck.dom.content_hash(true)
    );
    // independent site claims live in independent caches
    assert!(dir.path().join("cache").is_dir());
    assert!(dir
        .path()
        .join("docs")
        .join(format!("{island:032x}"))
        .join("cache")
        .is_dir());

    // reopening discovers the island from the directory
    drop(bundle);
    let mut again = Bundle::open(dir.path()).unwrap();
    assert_eq!(again.islands(), vec![island]);
    assert_eq!(
        again.reach().unwrap().islands,
        [island].into_iter().collect()
    );
}

#[test]
fn a_bundle_packs_and_explodes_losslessly() {
    let dir = tempfile::tempdir().unwrap();
    let mut bundle = Bundle::open(dir.path()).unwrap();
    let (island, deck, drawing) = seed(&mut bundle);
    let logo = bundle.put(b"shared logo").unwrap();

    let packed = bundle.pack(true).unwrap();
    assert_eq!(bundle.pack(true).unwrap(), packed, "deterministic");
    let names: Vec<String> = xsvg_store_log::read_archive(&packed)
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    assert_eq!(names[0], "xsvgdoc");
    assert!(
        names
            .iter()
            .any(|n| n == &format!("assets/{}", xsvg_store::asset_hex(&logo))),
        "assets at bundle root"
    );
    assert!(names
        .iter()
        .any(|n| n.starts_with(&format!("docs/{island:032x}/")) && n.ends_with(".seg")));
    assert!(
        names
            .iter()
            .any(|n| n == &format!("docs/{island:032x}/refs")),
        "island refs seed travels"
    );

    let exploded = tempfile::tempdir().unwrap();
    xsvg_store_log::unpack_to(&packed, exploded.path()).unwrap();
    let mut re = Bundle::open(exploded.path()).unwrap();
    assert_eq!(re.document_id(), bundle.document_id());
    assert_eq!(re.islands(), vec![island]);
    assert_eq!(
        materialize(re.root_mut()).content_hash(true),
        deck.dom.content_hash(true)
    );
    assert_eq!(
        materialize(re.island_mut(island).unwrap()).content_hash(true),
        drawing.dom.content_hash(true)
    );
    assert_eq!(re.get(&logo).unwrap().unwrap(), b"shared logo");
}

#[test]
fn a_packed_bundle_edits_every_member_in_place() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("deck.xsvgproj");
    let cache = home.path().join("cache");
    let (island, root_doc, mut drawing) = {
        let mut bundle = Bundle::open_packed(&file, &cache).unwrap();
        let (island, _, drawing) = seed(&mut bundle);
        (island, bundle.document_id(), drawing)
    };
    // one file, two piece sets, two caches
    assert!(cache.join(format!("{root_doc:032x}")).is_dir());
    assert!(cache.join(format!("{island:032x}")).is_dir());

    // edit the island alone: the root's bytes in the archive are untouched
    let before: Vec<(String, Vec<u8>)> =
        xsvg_store_log::read_archive(&std::fs::read(&file).unwrap())
            .into_iter()
            .filter(|(n, _)| !n.starts_with("docs/"))
            .collect();
    {
        let mut bundle = Bundle::open_packed(&file, &cache).unwrap();
        edit(&mut drawing, None);
        let is = bundle.island_mut(island).unwrap();
        is.append_batch(&tip_batch(&drawing)).unwrap();
        is.publish().unwrap();
    }
    let after: Vec<(String, Vec<u8>)> =
        xsvg_store_log::read_archive(&std::fs::read(&file).unwrap())
            .into_iter()
            .filter(|(n, _)| !n.starts_with("docs/"))
            .collect();
    assert_eq!(
        before, after,
        "an island publish rewrites the file but not the root's pieces"
    );

    let mut bundle = Bundle::open_packed(&file, &cache).unwrap();
    assert_eq!(bundle.islands(), vec![island]);
    assert!(
        bundle
            .island_mut(island)
            .unwrap()
            .load()
            .unwrap()
            .commits
            .len()
            >= 3
    );
}

#[test]
fn a_single_document_reader_leaves_islands_intact() {
    // Store.md §10: a bundle is safely inert to a reader that knows only one
    // document — it opens the root, and WRITING through it must not destroy
    // the entries it does not understand.
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("deck.xsvgproj");
    let cache = home.path().join("cache");
    let island = {
        let mut bundle = Bundle::open_packed(&file, &cache).unwrap();
        seed(&mut bundle).0
    };
    {
        let mut plain = LogStore::open_packed(&file, &home.path().join("other-cache")).unwrap();
        assert_eq!(plain.load().unwrap().commits.len(), 2, "sees the root only");
        let mut more = Repo::new(3);
        edit(&mut more, None);
        plain.append_batch(&batch_of(&more)).unwrap();
        plain.publish().unwrap(); // rewrites the archive
    }
    let mut bundle = Bundle::open_packed(&file, &cache).unwrap();
    assert_eq!(
        bundle.islands(),
        vec![island],
        "the island survived a foreign writer"
    );
    assert_eq!(
        bundle
            .island_mut(island)
            .unwrap()
            .load()
            .unwrap()
            .commits
            .len(),
        2
    );
}

#[test]
fn a_mailed_bundle_unions_member_by_member() {
    let mine = tempfile::tempdir().unwrap();
    let mut author = Bundle::open(mine.path()).unwrap();
    let (island, _, mut drawing) = seed(&mut author);
    let sent = author.pack(false).unwrap();

    // the recipient edits the island and adds a second island
    let theirs = tempfile::tempdir().unwrap();
    xsvg_store_log::unpack_to(&sent, theirs.path()).unwrap();
    let mut them = Bundle::open(theirs.path()).unwrap();
    edit(&mut drawing, None);
    them.island_mut(island)
        .unwrap()
        .append_batch(&tip_batch(&drawing))
        .unwrap();
    them.island_mut(island).unwrap().publish().unwrap();
    let second = them.create_island().unwrap();
    let mut other = Repo::new(9);
    edit(&mut other, None);
    them.island_mut(second)
        .unwrap()
        .append_batch(&batch_of(&other))
        .unwrap();
    them.island_mut(second).unwrap().publish().unwrap();
    let returned = them.pack(false).unwrap();

    let added = author.import_archive(&returned).unwrap();
    assert!(
        added >= 2,
        "their island segment and the new island's segment"
    );
    assert_eq!(author.islands(), {
        let mut v = vec![island, second];
        v.sort();
        v
    });
    assert_eq!(
        author
            .island_mut(island)
            .unwrap()
            .load()
            .unwrap()
            .commits
            .len(),
        3
    );
    assert_eq!(author.import_archive(&returned).unwrap(), 0, "idempotent");
}

#[test]
fn reachability_is_transitive_and_survives_deletion() {
    let dir = tempfile::tempdir().unwrap();
    let mut bundle = Bundle::open(dir.path()).unwrap();
    // root → a → b ; c is present but unreferenced ; the root also links a
    // ghost that never existed
    let a = bundle.create_island().unwrap();
    let b = bundle.create_island().unwrap();
    let c = bundle.create_island().unwrap();
    let ghost = 0xdead_beefu128;
    let pic = bundle.put(b"in b").unwrap();
    let orphan = bundle.put(b"nobody").unwrap();

    let mut ra = Repo::new(1);
    edit(&mut ra, None);
    edit(&mut ra, Some(&doc_ref(b)));
    bundle
        .island_mut(a)
        .unwrap()
        .append_batch(&batch_of(&ra))
        .unwrap();
    let mut rb = Repo::new(1);
    edit(&mut rb, None);
    edit(&mut rb, Some(&xsvg_store::asset_ref(&pic)));
    bundle
        .island_mut(b)
        .unwrap()
        .append_batch(&batch_of(&rb))
        .unwrap();
    let mut rc = Repo::new(1);
    edit(&mut rc, None);
    bundle
        .island_mut(c)
        .unwrap()
        .append_batch(&batch_of(&rc))
        .unwrap();

    let mut deck = Repo::new(1);
    edit(&mut deck, None);
    let link = edit(&mut deck, Some(&doc_ref(a)));
    edit(&mut deck, Some(&doc_ref(ghost)));
    // delete the link to `a` again — it stays one undo away
    let use_node = *deck
        .dom
        .children(deck.dom.children(DOC_NODE)[0])
        .first()
        .unwrap();
    let _ = link;
    deck.commit_with("remove", Origin::User, None, |dom, _| {
        let parent = dom.parent_of(use_node).unwrap();
        vec![Op::RemoveNode {
            id: use_node,
            parent,
            prev: None,
            payload: RawNode::Element {
                name: RawName::local("use"),
                attrs: dom.attrs_of(use_node),
            },
        }]
    });
    bundle.root_mut().append_batch(&batch_of(&deck)).unwrap();

    let reach = bundle.reach().unwrap();
    assert_eq!(
        reach.islands,
        [a, b].into_iter().collect(),
        "transitive through a"
    );
    assert_eq!(reach.missing, [ghost].into_iter().collect());
    assert_eq!(
        reach.assets,
        [pic].into_iter().collect(),
        "an island's asset counts at bundle level"
    );
    assert_eq!(bundle.unreachable_islands().unwrap(), vec![c]);
    assert_eq!(bundle.unreferenced_assets().unwrap(), vec![orphan]);
}

#[test]
fn origin_survives_bundle_transport_without_private_refs() {
    use xsvg_store::{DocumentOrigin, OriginKind, SourceFormat};
    let home = tempfile::tempdir().unwrap();
    let mut bundle = Bundle::open(&home.path().join("source")).unwrap();
    let island = bundle.create_island().unwrap();
    let root = DocumentOrigin {
        kind: OriginKind::Created,
        filename: None,
        format: None,
    };
    let drawing = DocumentOrigin {
        kind: OriginKind::Imported,
        filename: Some("fox.svg".into()),
        format: Some(SourceFormat::Svg),
    };
    bundle
        .root_mut()
        .append_batch(&PersistBatch {
            document_origin: Some(root.clone()),
            ..Default::default()
        })
        .unwrap();
    bundle
        .island_mut(island)
        .unwrap()
        .append_batch(&PersistBatch {
            document_origin: Some(drawing.clone()),
            ..Default::default()
        })
        .unwrap();
    let bytes = bundle.pack(false).unwrap();
    let path = home.path().join("copy.xsvgproj");
    std::fs::write(&path, &bytes).unwrap();
    let mut reopened = Bundle::open_packed(&path, &home.path().join("foreign-cache")).unwrap();
    assert_eq!(
        reopened.root_mut().load().unwrap().document_origin,
        Some(root)
    );
    assert_eq!(
        reopened
            .island_mut(island)
            .unwrap()
            .load()
            .unwrap()
            .document_origin,
        Some(drawing.clone())
    );
    let unpacked = home.path().join("unpacked");
    xsvg_store_log::unpack_to(&bytes, &unpacked).unwrap();
    assert_eq!(
        Bundle::open(&unpacked)
            .unwrap()
            .island(island)
            .unwrap()
            .document_origin()
            .unwrap(),
        Some(drawing)
    );
}

#[test]
fn native_reader_resolves_a_legacy_project_journal() {
    use std::io::Cursor;
    use xsvg_store::project::{heads, ProjectRecords};
    use xsvg_store_log::{read_project_journal, write_archive, PROJECT_JOURNAL_ENTRY};
    let fixture = br#"{"version":1,"unrelatedEditorField":true,"checkpoints":[{"id":"checkpoint","document":"root","name":"Before edit","order":7,"created":1,"commit":"n1","hash":"abc","frontier":{"root":{"commit":"n1","hash":"abc"},"drawing":{"commit":null,"hash":"def"}},"steps":[]}],"rasterAssets":{"family":[{"hash":"blob","parent":null,"label":"Original"}]}}"#;
    let archive = write_archive(&[(PROJECT_JOURNAL_ENTRY.into(), fixture.to_vec())]);
    let records: ProjectRecords<serde_json::Value> =
        read_project_journal(Cursor::new(archive)).unwrap().unwrap();
    let positions = heads(&records.checkpoints[0].frontier);
    assert_eq!(positions["root"].as_deref(), Some("n1"));
    assert_eq!(positions["drawing"], None);
    assert!(records.checkpoints[0].resources.is_none());
    let original = &records.raster_assets["family"][0];
    assert!(original.parent.is_none() && original.mime.is_none() && !original.independent);
    let plain = write_archive(&[("stylus.json".into(), b"{}".to_vec())]);
    let empty: ProjectRecords<serde_json::Value> =
        read_project_journal(Cursor::new(plain)).unwrap().unwrap();
    assert!(empty.checkpoints.is_empty() && empty.raster_assets.is_empty());
}
