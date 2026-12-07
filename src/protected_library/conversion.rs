//! REQ-PAP-346 / DET-PAP-341: automatic, payload-preserving startup conversion.
use super::*;

pub(super) fn convert(
    cache: &Path,
    package: &Path,
    previous: &Manifest,
    device: &str,
    key: &SigningKey,
) -> Result<Manifest, String> {
    if previous.schema == INDEX_SCHEMA || previous.lease.device_id != device {
        return Ok(previous.clone());
    }
    if previous.signer_public_key != signer_id(&key.verifying_key()) {
        return Err("the local signing key does not own the legacy library; conversion cannot take over its writer".into());
    }
    startup::begin();
    startup::report("indexing", None, None);
    let mut complete = BTreeMap::new();
    for entry in &previous.entries {
        validate_manifest_path(&entry.path)?;
        for parent in Path::new(&entry.path)
            .ancestors()
            .skip(1)
            .filter(|p| !p.as_os_str().is_empty())
        {
            let directory = directory_entry(parent)?;
            complete.insert(directory.path.clone(), directory);
        }
        complete.insert(entry.path.clone(), entry.clone());
    }
    let local = index_cache(cache, &previous.library_id)?;
    let mut store = index_store::IndexStore::new(package, &local)?;
    let root = path_index::PathIndex::new(&mut store).build(complete.into_values().collect())?;
    // Only index nodes are new; legacy payload objects remain untouched.
    index_store::publish_batch(&store.staged.values().cloned().collect::<Vec<_>>(), &local)?;
    let mut next = Manifest {
        schema: INDEX_SCHEMA,
        library_id: previous.library_id.clone(),
        generation: random_id()?,
        parent: Some(previous.generation.clone()),
        created_unix_ms: now_ms(),
        lease: previous.lease.clone(),
        entries: Vec::new(),
        index_root: root,
        signer_public_key: previous.signer_public_key.clone(),
        signature: String::new(),
    };
    next.signature = URL_SAFE_NO_PAD.encode(key.sign(&unsigned_manifest(&next)?).to_bytes());
    let path = package
        .join("generations")
        .join(format!("{}.json", next.generation));
    write_json_atomic(&path, &next).map_err(|e| e.to_string())?;
    protect_immutable_file(&path).map_err(|e| e.to_string())?;
    // Refuse a concurrently selected generation/lease; no implicit takeover.
    let head: Head = read_json(&package.join("HEAD")).map_err(|e| e.to_string())?;
    if head.library_id != previous.library_id
        || head.schema != previous.schema
        || head.generation != previous.generation
        || head.lease != previous.lease
    {
        return Err(
            "the library changed during conversion; restart to use its current generation".into(),
        );
    }
    startup::report("selecting", None, None);
    publish_head(
        package,
        &Head {
            schema: INDEX_SCHEMA,
            library_id: next.library_id.clone(),
            generation: next.generation.clone(),
            lease: next.lease.clone(),
        },
    )
    .map_err(|e| e.to_string())?;
    let reopened: Manifest = read_json(&path).map_err(|e| e.to_string())?;
    verify_manifest_signature(&reopened, Some(&next.signer_public_key))?;
    if reopened != next {
        return Err("converted generation did not reopen identically".into());
    }
    Ok(next)
}
