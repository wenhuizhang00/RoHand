//! `rohand rbx`: Roblox place and model files (.rbxl, .rbxlx, .rbxm, .rbxmx) read and edited without Studio, through
//! the rbx-dom crates.

use std::collections::HashMap;
use std::fs;
use std::io::{BufReader, BufWriter, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail};
use rbx_dom_weak::types::{Ref, Variant};
use rbx_dom_weak::{Instance, WeakDom, ustr};

use crate::util;

pub const SCRIPT_CLASSES: [&str; 3] = ["Script", "LocalScript", "ModuleScript"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Binary,
    Xml,
}

impl Format {
    fn from_extension(path: &Path) -> Option<Format> {
        match path.extension()?.to_str()?.to_lowercase().as_str() {
            "rbxl" | "rbxm" => Some(Format::Binary),
            "rbxlx" | "rbxmx" => Some(Format::Xml),
            _ => None,
        }
    }
}

/// Read a place or model file; the format is told by its first bytes, not its name.
pub fn load(path: &Path) -> anyhow::Result<(WeakDom, Format)> {
    let mut head = [0u8; 8];
    let mut f = fs::File::open(path).with_context(|| format!("could not open {}", path.display()))?;
    let n = f.read(&mut head)?;
    let format = if n >= 8 && &head == b"<roblox!" { Format::Binary } else { Format::Xml };
    let reader = BufReader::new(fs::File::open(path)?);
    let dom = match format {
        Format::Binary => rbx_binary::from_reader(reader)
            .map_err(|e| anyhow!("{}: not a readable binary Roblox file: {e}", path.display()))?,
        Format::Xml => rbx_xml::from_reader_default(reader)
            .map_err(|e| anyhow!("{}: not a readable XML Roblox file: {e}", path.display()))?,
    };
    Ok((dom, format))
}

pub fn save(path: &Path, dom: &WeakDom, format: Format) -> anyhow::Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", path.extension().and_then(|e| e.to_str()).unwrap_or("rbx")));
    {
        let writer =
            BufWriter::new(fs::File::create(&tmp).with_context(|| format!("could not write {}", tmp.display()))?);
        let top = dom.root().children();
        match format {
            Format::Binary => {
                rbx_binary::to_writer(writer, dom, top).map_err(|e| anyhow!("could not encode the file: {e}"))?
            }
            Format::Xml => {
                rbx_xml::to_writer_default(writer, dom, top).map_err(|e| anyhow!("could not encode the file: {e}"))?
            }
        }
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

/// `Workspace.Map.Spawn`, the way Studio names an instance (without the file's root).
pub fn path_of(dom: &WeakDom, r: Ref) -> String {
    let mut names = Vec::new();
    let mut cur = r;
    while cur != dom.root_ref() {
        let Some(inst) = dom.get_by_ref(cur) else { break };
        names.push(inst.name.as_str());
        cur = inst.parent();
    }
    names.reverse();
    names.join(".")
}

/// The instance at *path*: names separated by `/` (or by `.` when there is no `/`), `game` optional at the start.
pub fn resolve(dom: &WeakDom, path: &str) -> anyhow::Result<Ref> {
    let trimmed = path.trim().trim_matches('/');
    if trimmed.is_empty() || trimmed == "game" {
        return Ok(dom.root_ref());
    }
    let parts: Vec<&str> =
        if trimmed.contains('/') { trimmed.split('/').collect() } else { trimmed.split('.').collect() };
    let parts = if parts.first() == Some(&"game") { &parts[1..] } else { &parts[..] };
    let mut cur = dom.root_ref();
    for (i, name) in parts.iter().enumerate() {
        let inst = dom.get_by_ref(cur).ok_or_else(|| anyhow!("broken file"))?;
        let next = inst.children().iter().copied().find(|c| dom.get_by_ref(*c).is_some_and(|x| x.name == *name));
        cur = next.ok_or_else(|| {
            let at = if i == 0 { "the top level".to_string() } else { parts[..i].join(".") };
            let names: Vec<&str> =
                inst.children().iter().filter_map(|c| dom.get_by_ref(*c)).map(|x| x.name.as_str()).take(30).collect();
            anyhow!("no instance named {name:?} under {at}; children there: {}", names.join(", "))
        })?;
    }
    Ok(cur)
}

fn is_script(inst: &Instance) -> bool {
    SCRIPT_CLASSES.contains(&inst.class.as_str())
}

fn source_of(inst: &Instance) -> Option<&str> {
    match inst.properties.get(&ustr("Source")) {
        Some(Variant::String(s)) => Some(s.as_str()),
        _ => None,
    }
}

fn lines_of(text: &str) -> usize {
    if text.is_empty() { 0 } else { text.lines().count() }
}

/// An indented tree of the instances under *root*, at most *depth* levels and *max* lines.
pub fn tree(dom: &WeakDom, root: Ref, depth: Option<usize>, max: usize) -> String {
    let mut out = Vec::new();
    let mut hidden = 0usize;
    fn walk(
        dom: &WeakDom,
        r: Ref,
        level: usize,
        depth: Option<usize>,
        max: usize,
        out: &mut Vec<String>,
        hidden: &mut usize,
    ) {
        let Some(inst) = dom.get_by_ref(r) else { return };
        if out.len() >= max {
            *hidden += 1 + dom.descendants_of(r).count().saturating_sub(1);
            return;
        }
        let mut line = format!("{}{} [{}]", "  ".repeat(level), inst.name, inst.class);
        if is_script(inst) {
            line.push_str(&format!(" ({} lines)", lines_of(source_of(inst).unwrap_or(""))));
        }
        if depth.is_some_and(|d| level + 1 >= d) && !inst.children().is_empty() {
            line.push_str(&format!(" … {} descendants", dom.descendants_of(r).count().saturating_sub(1)));
            out.push(line);
            return;
        }
        out.push(line);
        for c in inst.children() {
            walk(dom, *c, level + 1, depth, max, out, hidden);
        }
    }
    let start: Vec<Ref> = if root == dom.root_ref() { dom.root().children().to_vec() } else { vec![root] };
    for r in start {
        walk(dom, r, 0, depth, max, &mut out, &mut hidden);
    }
    if hidden > 0 {
        out.push(format!("… {hidden} more instances (narrow it with --root or --depth, or raise --max)"));
    }
    out.join("\n")
}

fn num(f: f64) -> String {
    let s = format!("{f:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.to_string() }
}

fn enum_name(class: &str, property: &str, value: u32) -> Option<String> {
    let db = rbx_reflection_database::get().ok()?;
    let mut cur = db.classes.get(class);
    while let Some(c) = cur {
        if let Some(p) = c.properties.get(property) {
            if let rbx_reflection::DataType::Enum(name) = p.data_type {
                let e = db.enums.get(name)?;
                let item = e.items.iter().find(|(_, v)| **v == value)?.0;
                return Some(format!("Enum.{name}.{item}"));
            }
            return None;
        }
        cur = c.superclass.and_then(|s| db.classes.get(s));
    }
    None
}

/// A property value as a person reads it.
pub fn format_value(dom: &WeakDom, class: &str, property: &str, v: &Variant) -> String {
    match v {
        Variant::String(s) => {
            if property == "Source" || s.contains('\n') {
                format!("<{} lines, {} chars>", lines_of(s), s.chars().count())
            } else {
                format!("{s:?}")
            }
        }
        Variant::Bool(b) => b.to_string(),
        Variant::Int32(n) => n.to_string(),
        Variant::Int64(n) => n.to_string(),
        Variant::Float32(f) => num(*f as f64),
        Variant::Float64(f) => num(*f),
        Variant::Vector3(p) => format!("Vector3({}, {}, {})", num(p.x as f64), num(p.y as f64), num(p.z as f64)),
        Variant::Vector2(p) => format!("Vector2({}, {})", num(p.x as f64), num(p.y as f64)),
        Variant::Vector3int16(p) => format!("Vector3int16({}, {}, {})", p.x, p.y, p.z),
        Variant::Vector2int16(p) => format!("Vector2int16({}, {})", p.x, p.y),
        Variant::CFrame(c) => {
            let (p, o) = (c.position, c.orientation);
            let nums = [p.x, p.y, p.z, o.x.x, o.x.y, o.x.z, o.y.x, o.y.y, o.y.z, o.z.x, o.z.y, o.z.z];
            format!("CFrame({})", nums.iter().map(|n| num(*n as f64)).collect::<Vec<_>>().join(", "))
        }
        Variant::Color3(c) => format!("Color3({}, {}, {})", num(c.r as f64), num(c.g as f64), num(c.b as f64)),
        Variant::Color3uint8(c) => format!("Color3.fromRGB({}, {}, {})", c.r, c.g, c.b),
        Variant::BrickColor(b) => format!("BrickColor {b}"),
        Variant::UDim(u) => format!("UDim({}, {})", num(u.scale as f64), u.offset),
        Variant::UDim2(u) => {
            format!("UDim2({}, {}, {}, {})", num(u.x.scale as f64), u.x.offset, num(u.y.scale as f64), u.y.offset)
        }
        Variant::NumberRange(r) => format!("NumberRange({}, {})", num(r.min as f64), num(r.max as f64)),
        Variant::Enum(e) => {
            let n = e.to_u32();
            enum_name(class, property, n).map(|name| format!("{name} ({n})")).unwrap_or_else(|| n.to_string())
        }
        Variant::EnumItem(e) => format!("Enum.{}.{}", e.ty, e.value),
        Variant::Ref(r) => {
            if r.is_none() {
                "nil".into()
            } else if dom.get_by_ref(*r).is_some() {
                path_of(dom, *r)
            } else {
                "<an instance outside this file>".into()
            }
        }
        Variant::Tags(t) => format!("[{}]", t.iter().collect::<Vec<_>>().join(", ")),
        Variant::Attributes(a) => {
            let mut parts: Vec<String> =
                a.iter().map(|(k, v)| format!("{k} = {}", format_value(dom, class, k, v))).collect();
            parts.sort();
            format!("{{{}}}", parts.join(", "))
        }
        Variant::ContentId(c) => format!("{:?}", c.as_str()),
        Variant::Content(c) => match c.as_uri() {
            Some(uri) => format!("{uri:?}"),
            None => "<content>".into(),
        },
        Variant::BinaryString(b) => format!("<{} bytes>", Vec::<u8>::from(b.clone()).len()),
        Variant::SharedString(s) => format!("<shared, {} bytes>", s.data().len()),
        other => util::clip(&format!("{other:?}"), 200).to_string(),
    }
}

pub fn props(dom: &WeakDom, r: Ref) -> String {
    let Some(inst) = dom.get_by_ref(r) else { return String::new() };
    let mut out = vec![format!("{} [{}]", path_of(dom, r), inst.class)];
    let mut names: Vec<&str> = inst.properties.keys().map(|k| k.as_str()).collect();
    names.sort_unstable();
    for name in names {
        let v = &inst.properties[&ustr(name)];
        out.push(format!("  {name}: {}", format_value(dom, &inst.class, name, v)));
    }
    if !inst.children().is_empty() {
        let kids: Vec<String> = inst
            .children()
            .iter()
            .filter_map(|c| dom.get_by_ref(*c))
            .take(40)
            .map(|c| format!("{} [{}]", c.name, c.class))
            .collect();
        let more = inst.children().len().saturating_sub(40);
        out.push(format!(
            "  children ({}): {}{}",
            inst.children().len(),
            kids.join(", "),
            if more > 0 { format!(", … {more} more") } else { String::new() }
        ));
    }
    out.join("\n")
}

pub fn scripts(dom: &WeakDom) -> Vec<(Ref, String, String, usize)> {
    dom.descendants()
        .filter(|i| is_script(i))
        .map(|i| (i.referent(), path_of(dom, i.referent()), i.class.to_string(), lines_of(source_of(i).unwrap_or(""))))
        .collect()
}

pub fn find(dom: &WeakDom, class: Option<&str>, name: Option<&str>) -> Vec<String> {
    dom.descendants()
        .filter(|i| i.referent() != dom.root_ref())
        .filter(|i| class.is_none_or(|c| i.class.as_str() == c))
        .filter(|i| name.is_none_or(|n| util::glob_match(n, &i.name)))
        .map(|i| format!("{} [{}]", path_of(dom, i.referent()), i.class))
        .collect()
}

pub fn source(dom: &WeakDom, r: Ref) -> anyhow::Result<String> {
    let inst = dom.get_by_ref(r).ok_or_else(|| anyhow!("no such instance"))?;
    if !is_script(inst) {
        bail!("{} is a {}, not a Script, LocalScript or ModuleScript", path_of(dom, r), inst.class);
    }
    Ok(source_of(inst).unwrap_or("").to_string())
}

pub fn set_source(dom: &mut WeakDom, r: Ref, text: &str) -> anyhow::Result<()> {
    let label = path_of(dom, r);
    let inst = dom.get_by_ref_mut(r).ok_or_else(|| anyhow!("no such instance"))?;
    if !is_script(inst) {
        bail!("{label} is a {}, not a Script, LocalScript or ModuleScript", inst.class);
    }
    inst.properties.insert(ustr("Source"), Variant::String(text.to_string()));
    Ok(())
}

fn safe_name(name: &str) -> String {
    let cleaned: String =
        name.chars().map(|c| if "/\\:*?\"<>|".contains(c) || c.is_control() { '_' } else { c }).collect();
    let cleaned = cleaned.trim().trim_matches('.').to_string();
    if cleaned.is_empty() { "_".into() } else { cleaned }
}

/// Write every script as a file under *dir*, laid out like the instance tree: `.server.luau` for a Script,
/// `.client.luau` for a LocalScript, `.luau` for a ModuleScript. Returns the files written.
pub fn extract(dom: &WeakDom, dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut written = Vec::new();
    let mut used: HashMap<PathBuf, usize> = HashMap::new();
    for inst in dom.descendants().filter(|i| is_script(i)) {
        let mut chain = Vec::new();
        let mut cur = inst.parent();
        while cur != dom.root_ref() {
            let Some(p) = dom.get_by_ref(cur) else { break };
            chain.push(safe_name(&p.name));
            cur = p.parent();
        }
        chain.reverse();
        let folder = chain.iter().fold(dir.to_path_buf(), |acc, n| acc.join(n));
        let suffix = match inst.class.as_str() {
            "Script" => ".server.luau",
            "LocalScript" => ".client.luau",
            _ => ".luau",
        };
        let base = safe_name(&inst.name);
        let mut path = folder.join(format!("{base}{suffix}"));
        let count = used.entry(path.clone()).or_insert(0);
        *count += 1;
        if *count > 1 {
            path = folder.join(format!("{base} ({}){suffix}", count));
        }
        fs::create_dir_all(&folder)?;
        fs::write(&path, source_of(inst).unwrap_or(""))?;
        written.push(path);
    }
    Ok(written)
}

/// Save to *out* (its format by its extension) or back to *input* in the format it was read in.
pub fn save_as(input: &Path, out: Option<&Path>, dom: &WeakDom, read_as: Format) -> anyhow::Result<PathBuf> {
    let target = out.unwrap_or(input);
    let format = match out {
        Some(p) => {
            Format::from_extension(p).ok_or_else(|| anyhow!("{}: use .rbxl, .rbxm, .rbxlx or .rbxmx", p.display()))?
        }
        None => read_as,
    };
    save(target, dom, format)?;
    Ok(target.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::InstanceBuilder;

    fn sample() -> WeakDom {
        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let root = dom.root_ref();
        let rs = dom.insert(root, InstanceBuilder::new("ReplicatedStorage"));
        let shared = dom.insert(rs, InstanceBuilder::new("Folder").with_name("Shared"));
        dom.insert(
            shared,
            InstanceBuilder::new("ModuleScript")
                .with_name("Util")
                .with_property("Source", "return {\n\tanswer = 42,\n}\n"),
        );
        let sss = dom.insert(root, InstanceBuilder::new("ServerScriptService"));
        dom.insert(sss, InstanceBuilder::new("Script").with_name("Main").with_property("Source", "print('hi')"));
        let ws = dom.insert(root, InstanceBuilder::new("Workspace"));
        dom.insert(
            ws,
            InstanceBuilder::new("Part")
                .with_name("Baseplate")
                .with_property("Anchored", true)
                .with_property("Size", rbx_types::Vector3::new(512.0, 20.0, 512.0)),
        );
        dom
    }

    #[test]
    fn resolves_paths_with_dots_or_slashes() {
        let dom = sample();
        let a = resolve(&dom, "ReplicatedStorage.Shared.Util").unwrap();
        let b = resolve(&dom, "game/ReplicatedStorage/Shared/Util").unwrap();
        assert_eq!(a, b);
        assert_eq!(path_of(&dom, a), "ReplicatedStorage.Shared.Util");
        let err = resolve(&dom, "ReplicatedStorage.Nope").unwrap_err().to_string();
        assert!(err.contains("Shared"), "{err}");
    }

    #[test]
    fn round_trips_both_formats_and_edits_source() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["place.rbxl", "place.rbxlx"] {
            let path = dir.path().join(name);
            let dom = sample();
            save(&path, &dom, Format::from_extension(&path).unwrap()).unwrap();
            let (mut dom, format) = load(&path).unwrap();
            assert_eq!(format, Format::from_extension(&path).unwrap());
            let listed = tree(&dom, dom.root_ref(), None, 100);
            assert!(listed.contains("    Util [ModuleScript] (3 lines)"), "{listed}");
            let r = resolve(&dom, "ServerScriptService.Main").unwrap();
            assert_eq!(source(&dom, r).unwrap(), "print('hi')");
            set_source(&mut dom, r, "print('changed')").unwrap();
            save_as(&path, None, &dom, format).unwrap();
            let (dom, _) = load(&path).unwrap();
            let r = resolve(&dom, "ServerScriptService.Main").unwrap();
            assert_eq!(source(&dom, r).unwrap(), "print('changed')");
        }
    }

    #[test]
    fn extracts_scripts_and_formats_properties() {
        let dom = sample();
        let dir = tempfile::tempdir().unwrap();
        let files = extract(&dom, dir.path()).unwrap();
        assert_eq!(files.len(), 2);
        assert!(dir.path().join("ReplicatedStorage/Shared/Util.luau").is_file());
        assert!(dir.path().join("ServerScriptService/Main.server.luau").is_file());
        let r = resolve(&dom, "Workspace.Baseplate").unwrap();
        let text = props(&dom, r);
        assert!(text.contains("Anchored: true"), "{text}");
        assert!(text.contains("Size: Vector3(512, 20, 512)"), "{text}");
        assert_eq!(find(&dom, Some("Script"), None), vec!["ServerScriptService.Main [Script]".to_string()]);
        assert_eq!(find(&dom, None, Some("u*")).len(), 1);
    }

    #[test]
    fn names_enum_values() {
        assert_eq!(enum_name("Part", "Material", 256).as_deref(), Some("Enum.Material.Plastic"));
    }
}
