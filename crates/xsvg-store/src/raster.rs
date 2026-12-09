//! Version families in a project journal and their active bindings in the
//! root document. Switching a binding leaves every placement and blob intact.
use crate::{asset_hex, parse_asset_hex, parse_asset_ref};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use xsvg_dom::{Dom, RawName, DOC_NODE};

pub const RASTER_SCHEME: &str = "stylus-raster://";

pub const TILE_RECIPE_MIME: &str = "application/vnd.xsvg.raster-tiles+json";
pub const TILE_SIZE: u32 = 64;

/// Physical image storage for a sparse version. Tile codecs and display
/// representations are chosen by the host. See docs/Store.md §9.
#[derive(Serialize, Deserialize, Debug)]
pub struct TileRecipe {
    pub version: u8,
    pub parent: String,
    pub width: u32,
    pub height: u32,
    pub tiles: Vec<TileRef>,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct TileRef {
    pub index: u64,
    pub hash: String,
}

impl TileRecipe {
    pub fn validate(&self, contains: impl Fn(&str) -> bool) -> bool {
        let valid = |hash: &str| parse_asset_hex(hash).is_some() && contains(hash);
        let count =
            u64::from(self.width.div_ceil(TILE_SIZE)) * u64::from(self.height.div_ceil(TILE_SIZE));
        self.version == 1
            && valid(&self.parent)
            && !self.tiles.is_empty()
            && self
                .tiles
                .iter()
                .all(|tile| tile.index < count && valid(&tile.hash))
            && self
                .tiles
                .windows(2)
                .all(|pair| pair[0].index < pair[1].index)
    }
}

fn valid_id(id: &str) -> bool {
    crate::parse_doc_hex(id).is_some()
}
pub fn parse_ref(value: &str) -> Option<&str> {
    value.strip_prefix(RASTER_SCHEME).filter(|id| valid_id(id))
}
pub fn raster_ref(id: &str) -> Result<String, String> {
    if !valid_id(id) {
        return Err("Invalid raster asset id".into());
    }
    Ok(format!("{RASTER_SCHEME}{id}"))
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct RasterVersion {
    pub hash: String,
    pub parent: Option<usize>,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub independent: bool,
}
pub type RasterArchive = BTreeMap<String, Vec<RasterVersion>>;
impl RasterVersion {
    pub fn original(hash: String, mime: Option<String>, independent: bool) -> Self {
        Self {
            hash,
            mime,
            independent,
            parent: None,
            label: "Original".into(),
        }
    }
}
/// An edit may finish after the active version has changed. Retain the new
/// child at its requested parent while respecting the intervening checkout.
pub fn append_version(
    versions: &mut Vec<RasterVersion>,
    version: RasterVersion,
    active: usize,
    expected_active: usize,
) -> Result<usize, String> {
    if active >= versions.len()
        || version.parent.is_none_or(|p| p >= versions.len())
        || parse_asset_hex(&version.hash).is_none()
    {
        return Err("Invalid raster version or parent".into());
    }
    let index = versions.len();
    versions.push(version);
    Ok(if active == expected_active {
        index
    } else {
        active
    })
}

#[derive(Serialize, Deserialize, Debug)]
pub struct RasterBinding {
    pub node: String,
    pub hash: String,
    pub version: usize,
}
pub type Bindings = BTreeMap<String, RasterBinding>;

pub fn bindings(dom: &Dom) -> Bindings {
    let child = |id, name| {
        dom.child_ids(id)
            .find(|&c| dom.name_of(c).as_ref() == Some(&RawName::prefixed("x", name)))
    };
    let library = dom
        .child_ids(DOC_NODE)
        .find(|&id| dom.is_element(id))
        .and_then(|root| child(root, "doc"))
        .and_then(|doc| child(doc, "assets"));
    let mut result = Bindings::new();
    if let Some(library) = library {
        for node in dom.child_ids(library) {
            if dom.name_of(node) != Some(RawName::prefixed("x", "asset")) {
                continue;
            }
            let attr = |key| dom.attr(node, &RawName::local(key));
            let Some(id) = attr("ref").and_then(|s| s.strip_prefix("raster:")) else {
                continue;
            };
            let Some(hash) = attr("href").and_then(parse_asset_ref) else {
                continue;
            };
            let Ok(version) = attr("version").unwrap_or("0").parse() else {
                continue;
            };
            result.insert(
                id.into(),
                RasterBinding {
                    node: node.wire(),
                    hash: asset_hex(&hash),
                    version,
                },
            );
        }
    }
    result
}

pub fn resolve_refs(mut source: &str, bindings: &Bindings) -> Result<String, String> {
    let mut out = String::with_capacity(source.len());
    while let Some(i) = source.find(RASTER_SCHEME) {
        out.push_str(&source[..i]);
        source = &source[i + RASTER_SCHEME.len()..];
        let Some(id) = source.get(..32).filter(|s| valid_id(s)) else {
            out.push_str(RASTER_SCHEME);
            continue;
        };
        let binding = bindings
            .get(id)
            .ok_or_else(|| format!("A versioned image is missing from this project: {id}"))?;
        if parse_asset_hex(&binding.hash).is_none() {
            return Err("Invalid raster blob hash".into());
        }
        out.push_str(crate::ASSET_SCHEME);
        out.push_str(&binding.hash);
        source = &source[32..];
    }
    out.push_str(source);
    Ok(out)
}

/// Stable ids for pre-versioned placements. A copied family shares its bytes
/// with the original without taking its identity. The transient reservations
/// also distinguish imports before their first library entries are committed.
#[derive(Default)]
pub struct RasterIds {
    families: BTreeSet<String>,
    originals: BTreeMap<String, String>,
    reserved: BTreeMap<String, String>,
}
impl RasterIds {
    pub fn index(&mut self, archive: &RasterArchive) {
        self.families = archive.keys().cloned().collect();
        self.originals.clear();
        for (id, versions) in archive {
            if let Some(original) = versions.first().filter(|v| !v.independent) {
                self.originals
                    .entry(original.hash.clone())
                    .or_insert_with(|| id.clone());
            }
        }
    }
    pub fn claim(&mut self, hash: &str) -> Result<String, String> {
        if let Some(id) = self.originals.get(hash) {
            return Ok(id.clone());
        }
        if parse_asset_hex(hash).is_none() {
            return Err("Invalid raster blob hash".into());
        }
        let mut id = hash[..32].to_owned();
        let mut collision = 0;
        while self.families.contains(&id) || self.reserved.get(&id).is_some_and(|h| h != hash) {
            collision += 1;
            id = blake3::hash(format!("{hash}:{collision}").as_bytes()).to_hex()[..32].to_owned();
        }
        self.reserved.insert(id.clone(), hash.to_owned());
        Ok(id)
    }
    pub fn original_hash(&self, id: &str) -> Option<&str> {
        self.reserved.get(id).map(String::as_str)
    }
}

/// Attributes of the single active binding. An explicit restore preserves
/// latestVersion; a newly appended child updates it even when inactive.
pub fn binding_attrs(
    id: &str,
    href: &str,
    version: usize,
    appended: Option<usize>,
) -> Result<BTreeMap<&'static str, String>, String> {
    if !valid_id(id) || parse_asset_ref(href).is_none() {
        return Err("Invalid raster binding".into());
    }
    let mut attrs = BTreeMap::from([
        ("ref", format!("raster:{id}")),
        ("href", href.to_owned()),
        ("version", version.to_string()),
    ]);
    if let Some(index) = appended {
        attrs.insert("latestVersion", index.to_string());
    }
    Ok(attrs)
}
#[cfg(test)]
mod tests {
    use super::*;
    use xsvg_edit::{import_xml, SiteClock};

    #[test]
    fn tile_recipe_validates_sparse_edges_and_dependencies() {
        let base = "ab".repeat(32);
        let hash = "cd".repeat(32);
        let tile = |index| TileRef {
            index,
            hash: hash.clone(),
        };
        let mut recipe = TileRecipe {
            version: 1,
            parent: base.clone(),
            width: 129,
            height: 65,
            tiles: vec![tile(2), tile(5)],
        };
        assert!(recipe.validate(|key| key == base || key == hash));
        assert!(!recipe.validate(|key| key == base));
        assert!(!recipe.validate(|key| key == hash));
        for invalid in [
            vec![tile(6)],
            vec![tile(2), tile(2)],
            vec![tile(3), tile(1)],
            vec![],
        ] {
            recipe.tiles = invalid;
            assert!(!recipe.validate(|_| true));
        }
    }

    #[test]
    fn independent_copies_and_prefix_collisions_keep_separate_ids() {
        let a = "ab".repeat(32);
        let b = format!("{}{}", &a[..32], "cd".repeat(16));
        let mut ids = RasterIds::default();
        let first = ids.claim(&a).unwrap();
        let second = ids.claim(&b).unwrap();
        assert_ne!(first, second);
        assert_eq!(ids.claim(&b).unwrap(), second);
        let copy = "01".repeat(16);
        ids.index(&BTreeMap::from([
            (
                copy.clone(),
                vec![RasterVersion::original(a.clone(), None, true)],
            ),
            (
                second.clone(),
                vec![RasterVersion::original(b.clone(), None, false)],
            ),
        ]));
        assert_eq!(ids.claim(&a).unwrap(), first);
        assert_eq!(ids.claim(&b).unwrap(), second);
        let href = format!("xsvg-asset://{a}");
        assert_eq!(
            binding_attrs(&copy, &href, 0, Some(2)).unwrap()["latestVersion"],
            "2"
        );
        assert!(!binding_attrs(&copy, &href, 0, None)
            .unwrap()
            .contains_key("latestVersion"));
    }

    #[test]
    fn branches_and_concurrent_results_keep_the_requested_parent() {
        let original = RasterVersion::original("aa".repeat(32), None, true);
        let mut versions = vec![original];
        let edited = RasterVersion {
            hash: "bb".repeat(32),
            parent: Some(0),
            label: "edit".into(),
            mime: Some("image/webp".into()),
            independent: false,
        };
        assert_eq!(
            append_version(&mut versions, edited.clone(), 0, 0).unwrap(),
            1
        );
        assert_eq!(
            append_version(&mut versions, edited.clone(), 1, 0).unwrap(),
            1
        );
        assert_eq!(versions[2].parent, Some(0));
        assert!(append_version(
            &mut versions,
            RasterVersion {
                parent: Some(3),
                ..edited
            },
            0,
            0
        )
        .is_err());
        assert_eq!(versions.len(), 3);
    }

    #[test]
    fn resolve_each_placement_through_the_active_root_binding() {
        let id = "01".repeat(16);
        let href = raster_ref(&id).unwrap();
        let hash = "de".repeat(32);
        let src = format!(
            r#"<svg xmlns:x="https://xsvg.visioncortex.org"><x:doc><x:assets><x:asset ref="raster:{id}" version="2" href="xsvg-asset://{hash}"/></x:assets></x:doc><g><image href="{href}"/></g><image href="{href}"/></svg>"#
        );
        let (dom, _) = import_xml(&src, &mut SiteClock::new(3)).unwrap();
        let map = bindings(&dom);
        assert_eq!(map[&id].version, 2);
        assert_eq!(map[&id].hash, hash);
        let out = resolve_refs(&src, &map).unwrap();
        assert_eq!(out.matches(&format!("xsvg-asset://{hash}")).count(), 3);
        assert_eq!(parse_ref(&href), Some(id.as_str()));
        assert!(resolve_refs(&href, &Bindings::new()).is_err());
        let malformed = format!("{RASTER_SCHEME}{}🐈", "1".repeat(31));
        assert_eq!(resolve_refs(&malformed, &map).unwrap(), malformed);
    }
}
