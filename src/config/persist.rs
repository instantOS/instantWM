//! Patch the main document only. Never serialize the effective configuration:
//! it contains defaults, included values and unrelated temporary changes.
use super::{config_toml, resolve_config};
use crate::{backend::BackendKind, core_state::EffectiveConfig};
use serde::Serialize;
use serde_json::Value;
use std::{fs, io::Write, path::Path};
use toml_edit::{DocumentMut, Item, Table, TableLike};

pub(crate) type Edit = (String, Option<Value>);

fn patch(table: &mut dyn TableLike, path: &[&str], value: Option<Value>) -> Result<(), String> {
    let key = path[0];
    if path.len() > 1 {
        if !table.contains_key(key) {
            if value.is_none() {
                return Ok(());
            }
            let mut section = Table::new();
            section.set_implicit(path.len() > 2);
            table.insert(key, Item::Table(section));
        }
        let child = table
            .get_mut(key)
            .and_then(Item::as_table_like_mut)
            .ok_or_else(|| format!("{key} is not a table"))?;
        let remove = value.is_none();
        let was_present = path.len() == 2 && child.contains_key(path[1]);
        patch(child, &path[1..], value)?;
        if remove && was_present && child.is_empty() {
            table.remove(key);
        }
    } else if let Some(mut value) = value {
        // Optional fields inside records (e.g. keyboard variants) have no TOML null.
        if let Some(records) = value.as_array_mut() {
            for record in records {
                if let Some(fields) = record.as_object_mut() {
                    fields.retain(|_, v| !v.is_null());
                }
            }
        }
        let mut next = value
            .serialize(toml_edit::ser::ValueSerializer::new())
            .map_err(|e| e.to_string())?;
        if let Some(item) = table.get_mut(key) {
            if let Some(old) = item.as_value() {
                *next.decor_mut() = old.decor().clone();
            }
            *item = Item::Value(next);
        } else {
            table.insert(key, Item::Value(next));
        }
    } else {
        table.remove(key);
    }
    Ok(())
}

fn main_path() -> Result<std::path::PathBuf, String> {
    Ok(dirs::config_dir()
        .ok_or("no config directory")?
        .join("instantwm/config.toml"))
}

pub(crate) fn save<T>(
    backend: BackendKind,
    edits: Vec<Edit>,
    validate: impl FnOnce(&EffectiveConfig) -> Result<T, String>,
) -> Result<T, String> {
    let path = main_path()?;
    save_at(&path, backend, edits, validate).map_err(|e| format!("{}: {e}", path.display()))
}

fn save_at<T>(
    path: &Path,
    backend: BackendKind,
    edits: Vec<Edit>,
    validate: impl FnOnce(&EffectiveConfig) -> Result<T, String>,
) -> Result<T, String> {
    let io = |e: std::io::Error| e.to_string();
    let dest = if path.is_symlink() {
        path.canonicalize().map_err(io)?
    } else {
        path.to_owned()
    };
    let read = || match fs::read_to_string(&dest) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io(e)),
    };
    let original = read()?;
    let text = original.as_deref().unwrap_or_default();
    let mut doc = text.parse::<DocumentMut>().map_err(|e| e.to_string())?;
    for (key, value) in edits {
        let (section, rest) = key.split_once('.').ok_or("missing field")?;
        if matches!(section, "input" | "monitors") {
            let (id, field) = rest.rsplit_once('.').ok_or("missing identifier")?;
            patch(doc.as_table_mut(), &[section, id, field], value)?;
        } else {
            patch(doc.as_table_mut(), &[section, rest], value)?;
        }
    }
    let updated = doc.to_string();
    let candidate = resolve_config(config_toml::parse_edit(path, &updated)?, backend)?;
    let result = validate(&candidate)?;
    if updated == text {
        return Ok(result);
    }
    let dir = dest.parent().ok_or("missing parent directory")?;
    fs::create_dir_all(dir).map_err(io)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(io)?;
    if original.is_some() {
        let permissions = fs::metadata(&dest).map_err(io)?.permissions();
        if permissions.readonly() {
            return Err("read-only configuration".into());
        }
        fs::File::options().write(true).open(&dest).map_err(io)?;
        tmp.as_file().set_permissions(permissions).map_err(io)?;
    }
    tmp.write_all(updated.as_bytes()).map_err(io)?;
    tmp.as_file().sync_all().map_err(io)?;
    if read()? != original {
        return Err("configuration changed during edit, retry".into());
    }
    tmp.persist(dest).map_err(|e| e.to_string())?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn read_only_and_concurrent_changes_are_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let edits = || vec![("animations.enabled".into(), Some(Value::Bool(false)))];
        let first = "animations = { enabled = true } # keep\n";
        fs::write(&path, first).unwrap();
        let mut mode = fs::metadata(&path).unwrap().permissions();
        let writable = mode.clone();
        mode.set_readonly(true);
        fs::set_permissions(&path, mode).unwrap();
        assert!(save_at(&path, BackendKind::X11, edits(), |_| Ok(())).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), first);
        fs::set_permissions(&path, writable).unwrap();
        assert!(
            save_at(&path, BackendKind::X11, edits(), |_| {
                fs::write(&path, "# newer\n").unwrap();
                Ok(())
            })
            .is_err()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "# newer\n");
    }
}
