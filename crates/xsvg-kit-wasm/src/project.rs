//! JS owns the live KitDoc handles. The map adapter borrows one at a time;
//! planning, replay and rollback use the same store operation as native hosts.
use super::{err, KitDoc};
use js_sys::Map;
use serde::{de::DeserializeOwned, Serialize};
use wasm_bindgen::prelude::*;
use xsvg_store::{
    project::{self, Frontier, Position, ProjectMember, Revision, Travel},
    raster,
};

fn read<T: DeserializeOwned>(s: &str) -> Result<T, JsError> {
    serde_json::from_str(s).map_err(err)
}
fn write<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("project wire record")
}

#[wasm_bindgen(typescript_custom_section)]
const TYPES: &str = r#"
export interface ProjectRevision { commit: string | null; hash: string }
export type ProjectFrontier = Record<string, ProjectRevision>;
export interface ProjectHistoryStep { id: string; label: string; at?: number }
export interface ProjectCheckpoint<A> extends ProjectRevision {
    id: string; document: string; name: string; created: number; order: number;
    frontier: ProjectFrontier; steps: ProjectHistoryStep[];
    actor?: A; revision?: number | null; resources?: string[];
}
export interface RasterVersion { hash: string; parent: number | null; label: string; mime?: string; independent?: true }
export type RasterArchive = Record<string, RasterVersion[]>;
export interface RasterBinding { node: string; hash: string; version: number }
"#;

#[wasm_bindgen]
impl KitDoc {
    /// An isolated copy for historical inspection. The live document keeps its head.
    #[wasm_bindgen(js_name=copyAtCommit)]
    pub fn copy_at_commit(&self, commit: &str) -> Result<KitDoc, JsError> {
        let mut copy = Self::import_batch(&self.export_batch())?;
        let target = super::nid(commit)?;
        if copy.repo.head_commit() != Some(target)
            && !copy.repo.checkout(target, None).map_err(err)?
        {
            return Err(err("The recorded commit is unavailable."));
        }
        Ok(copy)
    }

    #[wasm_bindgen(js_name=rasterBindings)]
    pub fn raster_bindings(&self) -> String {
        write(&raster::bindings(&self.repo.dom))
    }
    #[wasm_bindgen(js_name=projectRevision)]
    pub fn project_revision(&self) -> String {
        write(&Revision::capture(&self.repo))
    }
    #[wasm_bindgen(js_name=planProjectTravel)]
    pub fn plan_project_travel(
        &self,
        commit: Option<String>,
        tip: Option<String>,
    ) -> Result<String, JsError> {
        self.no_open()?;
        Ok(write(
            &self
                .repo
                .plan(commit.as_deref(), tip.as_deref())
                .map_err(err)?,
        ))
    }
    #[wasm_bindgen(js_name=applyProjectPosition)]
    pub fn apply_project_position(&mut self, pos: &str) -> Result<(), JsError> {
        self.no_open()?;
        self.repo.travel(&read(pos)?).map_err(err)
    }
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "KitDoc")]
    type MemberHandle;
    #[wasm_bindgen(method, catch, js_name=planProjectTravel)]
    fn plan_member(
        this: &MemberHandle,
        commit: Option<String>,
        tip: Option<String>,
    ) -> Result<String, JsValue>;
    #[wasm_bindgen(method, catch, js_name=applyProjectPosition)]
    fn apply_member(this: &MemberHandle, pos: &str) -> Result<(), JsValue>;
}
fn message(error: JsValue) -> String {
    js_sys::Error::from(error).message().into()
}
impl ProjectMember for MemberHandle {
    fn plan(&self, commit: Option<&str>, tip: Option<&str>) -> Result<Option<Travel>, String> {
        let json = self
            .plan_member(commit.map(str::to_owned), tip.map(str::to_owned))
            .map_err(message)?;
        serde_json::from_str(&json).map_err(|e| e.to_string())
    }
    fn travel(&mut self, pos: &Position) -> Result<(), String> {
        self.apply_member(&write(pos)).map_err(message)
    }
}

#[wasm_bindgen(js_name=restoreProject)]
pub fn restore_project(
    #[wasm_bindgen(unchecked_param_type = "ReadonlyMap<string, KitDoc>")] docs: &Map,
    heads: &str,
    tips: &str,
) -> Result<String, JsError> {
    let mut members = std::collections::BTreeMap::new();
    for entry in docs.entries() {
        let pair = js_sys::Array::from(&entry.map_err(|e| err(message(e)))?);
        members.insert(
            pair.get(0)
                .as_string()
                .ok_or_else(|| err("Expected a project document id"))?,
            pair.get(1).unchecked_into::<MemberHandle>(),
        );
    }
    Ok(write(
        &project::restore_project(&mut members, &read(heads)?, &read(tips)?).map_err(err)?,
    ))
}
#[wasm_bindgen(js_name=projectHeads)]
pub fn project_heads(frontier: &str) -> Result<String, JsError> {
    Ok(write(&project::heads(&read(frontier)?)))
}
#[wasm_bindgen(js_name=sameProjectContent)]
pub fn same_project_content(a: &str, b: &str) -> Result<bool, JsError> {
    Ok(project::same_content(&read::<Frontier>(a)?, &read(b)?))
}

#[wasm_bindgen(js_name=parseRasterRef)]
pub fn parse_raster_ref(value: &str) -> Option<String> {
    raster::parse_ref(value).map(str::to_owned)
}
#[wasm_bindgen(js_name=rasterRef)]
pub fn raster_ref(id: &str) -> Result<String, JsError> {
    raster::raster_ref(id).map_err(err)
}
#[wasm_bindgen(js_name=resolveRasterRefs)]
pub fn resolve_raster_refs(source: &str, bindings: &str) -> Result<String, JsError> {
    raster::resolve_refs(source, &read(bindings)?).map_err(err)
}
#[wasm_bindgen(js_name=originalRasterVersion)]
pub fn original_raster_version(hash: String, mime: Option<String>, independent: bool) -> String {
    write(&raster::RasterVersion::original(hash, mime, independent))
}
#[wasm_bindgen(js_name=appendRasterVersion)]
pub fn append_raster_version(
    family: &str,
    hash: String,
    mime: String,
    label: String,
    parent: usize,
    active: usize,
    expected_active: usize,
) -> Result<String, JsError> {
    let mut versions = read(family)?;
    let version = raster::RasterVersion {
        hash,
        parent: Some(parent),
        mime: Some(mime),
        label,
        independent: false,
    };
    let active =
        raster::append_version(&mut versions, version, active, expected_active).map_err(err)?;
    Ok(write(
        &serde_json::json!({"versions":versions,"active":active}),
    ))
}

#[derive(Default)]
#[wasm_bindgen]
pub struct RasterIds(raster::RasterIds);
#[wasm_bindgen]
impl RasterIds {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self::default()
    }
    pub fn index(&mut self, archive: &str) -> Result<(), JsError> {
        self.0.index(&read(archive)?);
        Ok(())
    }
    pub fn claim(&mut self, hash: &str) -> Result<String, JsError> {
        self.0.claim(hash).map_err(err)
    }
    #[wasm_bindgen(js_name=originalHash)]
    pub fn original_hash(&self, id: &str) -> Option<String> {
        self.0.original_hash(id).map(str::to_owned)
    }
}
#[wasm_bindgen(js_name=rasterBindingAttrs)]
pub fn raster_binding_attrs(
    id: &str,
    href: &str,
    version: usize,
    appended: Option<usize>,
) -> Result<String, JsError> {
    Ok(write(
        &raster::binding_attrs(id, href, version, appended).map_err(err)?,
    ))
}
