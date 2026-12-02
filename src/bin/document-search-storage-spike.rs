//! Issue #728 Phase 0: choose search storage from measured Rust BM25 evidence.

use anyhow::{anyhow, bail, Context, Result};
use bm25::{
    DefaultTokenizer, Document as Bm25Document, EmbedderBuilder, Language, Scorer,
    SearchEngineBuilder, Tokenizer,
};
use papyrus::document_text::body_text;
use papyrus::store::DocumentStore;
use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::process::Command;
use std::time::Instant;
use sysinfo::{Pid, ProcessesToUpdate, System};
use tantivy::collector::{Count, TopDocs};
use tantivy::query::{QueryParser, TermQuery};
use tantivy::schema::{IndexRecordOption, Schema, Value, INDEXED, STORED, STRING, TEXT};
use tantivy::{doc, Index, TantivyDocument, Term};

const IDENTITY_COUNT: usize = 10;
const DOCUMENTS_PER_IDENTITY: usize = 200;
const ORDINARY_COUNT: usize = 1_800;
const LONG_COUNT: usize = 180;
const VERY_LARGE_COUNT: usize = 20;
const ORDINARY_BYTES: usize = 48 * 1024;
const LONG_BYTES: usize = 192 * 1024;
const VERY_LARGE_BYTES: usize = 1024 * 1024;
const PASSAGE_TOKENS: usize = 384;
const QUERY_COUNT: usize = 50;
const RSS_LIMIT_BYTES: u64 = 100 * 1024 * 1024;
const BUILD_LIMIT_MS: u128 = 5_000;
const QUERY_P95_LIMIT_US: u128 = 100_000;
const PERSISTENT_REBUILD_LIMIT_MS: u64 = 30_000;
const PERSISTENT_WARM_OPEN_LIMIT_MS: u64 = 250;
const PERSISTENT_REPLACE_LIMIT_MS: u64 = 1_000;
const SCRIPT_POISON: &str = "javascriptsearchpoison";
const STYLE_POISON: &str = "stylesearchpoison";
const ATTRIBUTE_POISON: &str = "attributesearchpoison";

#[derive(Debug)]
struct SearchTokenEmbedder;

impl bm25::TokenEmbedder for SearchTokenEmbedder {
    type EmbeddingSpace = u64;

    fn embed(token: &str) -> Self::EmbeddingSpace {
        let mut hasher = DefaultHasher::new();
        token.hash(&mut hasher);
        hasher.finish()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct PlannedDocument {
    ordinal: usize,
    identity: usize,
    minimum_visible_bytes: usize,
    tier: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CorpusSummary {
    documents: usize,
    identities: usize,
    ordinary_documents: usize,
    long_documents: usize,
    very_large_documents: usize,
    visible_bytes: u64,
    package_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PassageMeta {
    identity: usize,
    document: usize,
    passage: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct VariantReport {
    variant: String,
    documents: usize,
    passages: usize,
    visible_bytes: u64,
    rss_baseline_bytes: u64,
    rss_post_index_bytes: u64,
    rss_delta_bytes: u64,
    build_ms: u128,
    query_count: usize,
    correct_queries: usize,
    query_p50_us: u128,
    query_p95_us: u128,
    javascript_poison_matches: usize,
    style_poison_matches: usize,
    attribute_poison_matches: usize,
}

impl VariantReport {
    fn correct(&self) -> bool {
        self.query_count == QUERY_COUNT
            && self.correct_queries == self.query_count
            && self.javascript_poison_matches == 0
            && self.style_poison_matches == 0
            && self.attribute_poison_matches == 0
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct DecisionReport {
    schema_version: u32,
    generated_at: String,
    machine_os: String,
    machine_arch: String,
    corpus: CorpusSummary,
    passage_tokens: usize,
    token_embedding: String,
    thresholds: Thresholds,
    variants: Vec<VariantReport>,
    persistent: PersistentReport,
    selected_variant: Option<String>,
    selected_backend: Option<String>,
    decision: String,
    rationale: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistentManifest {
    schema_version: u32,
    documents: usize,
    passages: usize,
    visible_bytes: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct QueryEvidence {
    query_count: usize,
    correct_queries: usize,
    query_p50_us: u64,
    query_p95_us: u64,
    javascript_poison_matches: usize,
    style_poison_matches: usize,
    attribute_poison_matches: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistentOperationReport {
    documents: usize,
    passages: usize,
    visible_bytes: u64,
    elapsed_ms: u64,
    rss_baseline_bytes: u64,
    rss_post_operation_bytes: u64,
    rss_delta_bytes: u64,
    authoritative_packages_read: usize,
    #[serde(flatten)]
    queries: QueryEvidence,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistentReplaceReport {
    document: usize,
    passages: usize,
    stale_passages: usize,
    elapsed_ms: u64,
    rss_baseline_bytes: u64,
    rss_post_operation_bytes: u64,
    rss_delta_bytes: u64,
    authoritative_packages_read: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistentComparison {
    in_memory: String,
    bespoke_persistence: String,
    rationale: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistentReport {
    backend: String,
    index_bytes: u64,
    build: PersistentOperationReport,
    warm_open: PersistentOperationReport,
    replace: PersistentReplaceReport,
    comparison: PersistentComparison,
}

#[derive(Debug, Serialize, Deserialize)]
struct Thresholds {
    maximum_rss_delta_bytes: u64,
    maximum_build_ms: u128,
    maximum_query_p95_us: u128,
    minimum_documents: usize,
    maximum_persistent_rebuild_ms: u64,
    maximum_persistent_warm_open_ms: u64,
    maximum_persistent_replace_ms: u64,
    maximum_persistent_rss_delta_bytes: u64,
    maximum_persistent_index_to_visible_ratio: f32,
}

fn main() {
    if let Err(error) = run_cli() {
        eprintln!("document-search-storage-spike: {error:#}");
        std::process::exit(1);
    }
}

fn run_cli() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    match args.as_slice() {
        [command, root, count] if command == "generate" => {
            let count = parse_count(count)?;
            let summary = generate_corpus(Path::new(root), count)?;
            println!("{}", serde_json::to_string_pretty(&summary)?);
            Ok(())
        }
        [command, root, variant, count] if command == "measure" => {
            let count = parse_count(count)?;
            let report = measure_variant(Path::new(root), variant, count)?;
            println!("{}", serde_json::to_string(&report)?);
            Ok(())
        }
        [command, root, index, count] if command == "persistent-build" => {
            let count = parse_count(count)?;
            let report = persistent_build(Path::new(root), Path::new(index), count)?;
            println!("{}", serde_json::to_string(&report)?);
            Ok(())
        }
        [command, index] if command == "persistent-open" => {
            let report = persistent_open(Path::new(index))?;
            println!("{}", serde_json::to_string(&report)?);
            Ok(())
        }
        [command, root, index, document] if command == "persistent-replace" => {
            let document = parse_count(document).or_else(|_| {
                document
                    .parse::<usize>()
                    .context("document must be an integer")
            })?;
            let report = persistent_replace(Path::new(root), Path::new(index), document)?;
            println!("{}", serde_json::to_string(&report)?);
            Ok(())
        }
        [command, root, json, markdown, count] if command == "run" => {
            let count = parse_count(count)?;
            let root = Path::new(root);
            let summary = if corpus_exists(root) {
                validate_corpus(root, count)?
            } else {
                generate_corpus(root, count)?
            };
            let report = run_isolated(root, summary, count)?;
            write_report(&report, Path::new(json), Path::new(markdown))?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            Ok(())
        }
        _ => bail!(
            "usage: document-search-storage-spike generate <root> <documents> | \
             measure <root> <search-engine|scorer> <documents> | \
             persistent-build <root> <index> <documents> | \
             persistent-open <index> | persistent-replace <root> <index> <document> | \
             run <root> <report.json> <report.md> <documents>"
        ),
    }
}

fn parse_count(raw: &str) -> Result<usize> {
    let count = raw
        .parse::<usize>()
        .context("documents must be an integer")?;
    if count == 0 {
        bail!("documents must be greater than zero");
    }
    Ok(count)
}

fn corpus_exists(root: &Path) -> bool {
    root.join("identity-00").exists()
}

fn corpus_plan(count: usize) -> Vec<PlannedDocument> {
    (0..count)
        .map(|ordinal| {
            let (tier, minimum_visible_bytes) = if count >= 2_000 {
                if ordinal < ORDINARY_COUNT {
                    ("ordinary", ORDINARY_BYTES)
                } else if ordinal < ORDINARY_COUNT + LONG_COUNT {
                    ("long", LONG_BYTES)
                } else {
                    ("very-large", VERY_LARGE_BYTES)
                }
            } else {
                ("ordinary", 4 * 1024)
            };
            PlannedDocument {
                ordinal,
                identity: ordinal % IDENTITY_COUNT.min(count),
                minimum_visible_bytes,
                tier: tier.to_string(),
            }
        })
        .collect()
}

fn generate_corpus(root: &Path, count: usize) -> Result<CorpusSummary> {
    if root.exists() && fs::read_dir(root)?.next().is_some() {
        bail!(
            "refusing to generate into non-empty corpus root {}",
            root.display()
        );
    }
    fs::create_dir_all(root)?;
    for planned in corpus_plan(count) {
        let documents = root
            .join(format!("identity-{:02}", planned.identity))
            .join("documents");
        let node_fp = format!("{:064x}", planned.identity + 1);
        let store = DocumentStore::new(documents, node_fp)?;
        let title = format!("Benchmark document {:04}", planned.ordinal);
        let meta = store.create(&title, "default", "")?;
        let html = generated_body(&planned);
        store.update(&meta.id, None, Some(&html), "", None)?;
    }
    validate_corpus(root, count)
}

fn generated_body(planned: &PlannedDocument) -> String {
    const WORDS: &[&str] = &[
        "archive",
        "author",
        "budget",
        "chapter",
        "client",
        "contract",
        "decision",
        "design",
        "document",
        "evidence",
        "finance",
        "forecast",
        "history",
        "identity",
        "invoice",
        "library",
        "meeting",
        "migration",
        "milestone",
        "notes",
        "operations",
        "owner",
        "papyrus",
        "planning",
        "privacy",
        "project",
        "proposal",
        "quality",
        "record",
        "research",
        "review",
        "roadmap",
        "schedule",
        "security",
        "summary",
        "supplier",
        "timeline",
        "verification",
        "workflow",
        "workspace",
        "writing",
    ];
    let target = format!("documenttarget{:04}", planned.ordinal);
    let mut html = format!(
        "<article><h1>Project record {}</h1><p>{target} visible benchmark material.</p>\
         <script>const hidden = '{SCRIPT_POISON}';</script>\
         <style>.hidden::before {{ content: '{STYLE_POISON}'; }}</style>\
         <button onclick=\"{ATTRIBUTE_POISON}()\">Review action</button>",
        planned.ordinal
    );
    let mut visible_bytes = body_text(&html).len();
    let mut paragraph = 0usize;
    while visible_bytes < planned.minimum_visible_bytes {
        let mut fragment = String::new();
        if paragraph.is_multiple_of(11) {
            fragment.push_str("<section><h2>Working section</h2><table><tr><th>Topic</th><th>Finding</th></tr><tr><td>Evidence</td><td>Reviewed locally</td></tr></table></section>");
        } else if paragraph.is_multiple_of(7) {
            fragment.push_str(
                "<ul><li>First recorded observation</li><li>Second verified action</li></ul>",
            );
        }
        fragment.push_str("<p>");
        for word in 0..96 {
            let index = (planned.ordinal * 17 + paragraph * 13 + word * 7) % WORDS.len();
            fragment.push_str(WORDS[index]);
            fragment.push(' ');
        }
        fragment.push_str(&target);
        fragment.push_str("</p>");
        visible_bytes += body_text(&fragment).len() + 1;
        html.push_str(&fragment);
        paragraph += 1;
    }
    html.push_str("</article>");
    while body_text(&html).len() < planned.minimum_visible_bytes {
        html.push_str("<p>verified document evidence roadmap planning archive</p>");
    }
    html
}

fn identity_stores(root: &Path) -> Result<Vec<(usize, DocumentStore)>> {
    let mut stores = Vec::new();
    for entry in
        fs::read_dir(root).with_context(|| format!("read corpus root {}", root.display()))?
    {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(raw_index) = name.strip_prefix("identity-") else {
            continue;
        };
        let identity = raw_index
            .parse::<usize>()
            .context("invalid identity directory")?;
        let node_fp = format!("{:064x}", identity + 1);
        stores.push((
            identity,
            DocumentStore::new(entry.path().join("documents"), node_fp)?,
        ));
    }
    stores.sort_by_key(|(identity, _)| *identity);
    Ok(stores)
}

fn validate_corpus(root: &Path, expected: usize) -> Result<CorpusSummary> {
    let stores = identity_stores(root)?;
    let mut summary = CorpusSummary {
        documents: 0,
        identities: stores.len(),
        ordinary_documents: 0,
        long_documents: 0,
        very_large_documents: 0,
        visible_bytes: 0,
        package_bytes: 0,
    };
    let plan = corpus_plan(expected);
    let mut seen = vec![false; expected];
    for (identity, store) in stores {
        summary.package_bytes += directory_bytes(
            &root
                .join(format!("identity-{identity:02}"))
                .join("documents"),
        )?;
        for meta in store.list()? {
            let ordinal = title_ordinal(&meta.title)?;
            let planned = plan
                .get(ordinal)
                .ok_or_else(|| anyhow!("unexpected document {ordinal}"))?;
            if planned.identity != identity || seen[ordinal] {
                bail!("document {ordinal} has wrong identity or is duplicated");
            }
            let visible = body_text(&store.read(&meta.id)?.body_html);
            assert_projection_safe(&visible)?;
            if visible.len() < planned.minimum_visible_bytes {
                bail!(
                    "document {ordinal} is {} bytes, below {}",
                    visible.len(),
                    planned.minimum_visible_bytes
                );
            }
            if !visible.contains(&format!("documenttarget{ordinal:04}")) {
                bail!("document {ordinal} lost its visible target");
            }
            seen[ordinal] = true;
            summary.documents += 1;
            summary.visible_bytes += visible.len() as u64;
            match planned.tier.as_str() {
                "ordinary" => summary.ordinary_documents += 1,
                "long" => summary.long_documents += 1,
                "very-large" => summary.very_large_documents += 1,
                _ => unreachable!(),
            }
        }
    }
    if summary.documents != expected || seen.iter().any(|seen| !seen) {
        bail!(
            "expected {expected} readable packages, found {}",
            summary.documents
        );
    }
    if expected >= 2_000
        && (summary.identities != IDENTITY_COUNT
            || summary.ordinary_documents != ORDINARY_COUNT
            || summary.long_documents != LONG_COUNT
            || summary.very_large_documents != VERY_LARGE_COUNT)
    {
        bail!("normative 2,000-document tier or identity distribution is incomplete");
    }
    if expected >= 2_000 {
        for identity in 0..IDENTITY_COUNT {
            let store = DocumentStore::new(
                root.join(format!("identity-{identity:02}"))
                    .join("documents"),
                format!("{:064x}", identity + 1),
            )?;
            if store.list()?.len() != DOCUMENTS_PER_IDENTITY {
                bail!("identity {identity} does not contain exactly {DOCUMENTS_PER_IDENTITY} documents");
            }
        }
    }
    Ok(summary)
}

fn title_ordinal(title: &str) -> Result<usize> {
    title
        .strip_prefix("Benchmark document ")
        .ok_or_else(|| anyhow!("unexpected benchmark title {title:?}"))?
        .parse::<usize>()
        .context("invalid benchmark ordinal")
}

fn assert_projection_safe(visible: &str) -> Result<()> {
    for poison in [SCRIPT_POISON, STYLE_POISON, ATTRIBUTE_POISON] {
        if visible.contains(poison) {
            bail!("canonical visible-text projection leaked {poison}");
        }
    }
    Ok(())
}

fn directory_bytes(path: &Path) -> Result<u64> {
    let mut bytes = 0u64;
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let metadata = entry.metadata()?;
        bytes += if metadata.is_dir() {
            directory_bytes(&entry.path())?
        } else {
            metadata.len()
        };
    }
    Ok(bytes)
}

fn measure_variant(root: &Path, variant: &str, expected: usize) -> Result<VariantReport> {
    let stores = identity_stores(root)?;
    let document_count = stores.iter().try_fold(0usize, |count, (_, store)| {
        Ok::<_, anyhow::Error>(count + store.list()?.len())
    })?;
    if document_count != expected {
        bail!("measurement expected {expected} documents, found {document_count}");
    }
    let mut system = System::new().context("cannot read process memory on this computer")?;
    let baseline = current_rss(&mut system)?;
    match variant {
        "search-engine" => measure_search_engine(stores, document_count, baseline, system),
        "scorer" => measure_scorer(stores, document_count, baseline, system),
        _ => bail!("unknown variant {variant:?}"),
    }
}

fn current_rss(system: &mut System) -> Result<u64> {
    let pid = Pid::from_u32(std::process::id());
    system.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
    system
        .process(pid)
        .map(|process| process.memory())
        .ok_or_else(|| anyhow!("current process RSS is unavailable"))
}

fn for_each_document<F>(stores: &[(usize, DocumentStore)], mut visit: F) -> Result<(usize, u64)>
where
    F: FnMut(PassageMeta, String) -> Result<()>,
{
    let tokenizer = DefaultTokenizer::new(Language::English);
    let mut passages = 0usize;
    let mut visible_bytes = 0u64;
    for (identity, store) in stores {
        for meta in store.list()? {
            let document = title_ordinal(&meta.title)?;
            let visible = body_text(&store.read(&meta.id)?.body_html);
            assert_projection_safe(&visible)?;
            visible_bytes += visible.len() as u64;
            let tokens = tokenizer.tokenize(&visible);
            for (passage, token_chunk) in tokens.chunks(PASSAGE_TOKENS).enumerate() {
                visit(
                    PassageMeta {
                        identity: *identity,
                        document,
                        passage,
                    },
                    token_chunk.join(" "),
                )?;
                passages += 1;
            }
        }
    }
    Ok((passages, visible_bytes))
}

const PERSISTENT_MANIFEST: &str = "papyrus-search-manifest.json";

fn persistent_schema() -> Schema {
    let mut builder = Schema::builder();
    builder.add_text_field("document_key", STRING | STORED);
    builder.add_u64_field("identity", INDEXED | STORED);
    builder.add_u64_field("document", INDEXED | STORED);
    builder.add_u64_field("passage", STORED);
    builder.add_text_field("body", TEXT);
    builder.build()
}

fn persistent_fields(schema: &Schema) -> Result<(tantivy::schema::Field, tantivy::schema::Field)> {
    Ok((schema.get_field("document_key")?, schema.get_field("body")?))
}

fn add_persistent_passage(
    writer: &mut tantivy::IndexWriter,
    schema: &Schema,
    meta: &PassageMeta,
    text: &str,
) -> Result<()> {
    let key = schema.get_field("document_key")?;
    let identity = schema.get_field("identity")?;
    let document = schema.get_field("document")?;
    let passage = schema.get_field("passage")?;
    let body = schema.get_field("body")?;
    writer.add_document(doc!(
        key => format!("document-{:04}", meta.document),
        identity => meta.identity as u64,
        document => meta.document as u64,
        passage => meta.passage as u64,
        body => text.to_string(),
    ))?;
    Ok(())
}

fn write_persistent_manifest(index_path: &Path, manifest: &PersistentManifest) -> Result<()> {
    fs::write(
        index_path.join(PERSISTENT_MANIFEST),
        format!("{}\n", serde_json::to_string_pretty(manifest)?),
    )?;
    Ok(())
}

fn read_persistent_manifest(index_path: &Path) -> Result<PersistentManifest> {
    let bytes = fs::read(index_path.join(PERSISTENT_MANIFEST))?;
    let manifest: PersistentManifest = serde_json::from_slice(&bytes)?;
    if manifest.schema_version != 1 {
        bail!("unsupported persistent benchmark manifest schema");
    }
    Ok(manifest)
}

fn persistent_query_evidence(index: &Index, document_count: usize) -> Result<QueryEvidence> {
    let schema = index.schema();
    let (_, body) = persistent_fields(&schema)?;
    let document = schema.get_field("document")?;
    let reader = index.reader()?;
    let searcher = reader.searcher();
    let parser = QueryParser::for_index(index, vec![body]);
    let tokenizer = DefaultTokenizer::new(Language::English);
    let mut latencies = Vec::with_capacity(QUERY_COUNT);
    let mut correct = 0usize;
    for query_index in 0..QUERY_COUNT {
        let expected = (query_index * 37) % document_count;
        let query_text = tokenizer
            .tokenize(&format!("documenttarget{expected:04}"))
            .join(" ");
        let query = parser.parse_query(&query_text)?;
        let started = Instant::now();
        let top = searcher.search(&query, &TopDocs::with_limit(1).order_by_score())?;
        latencies.push(started.elapsed().as_micros());
        let actual = if let Some((_, address)) = top.first() {
            let stored: TantivyDocument = searcher.doc(*address)?;
            stored.get_first(document).and_then(|value| value.as_u64())
        } else {
            None
        };
        if actual == Some(expected as u64) {
            correct += 1;
        }
    }
    latencies.sort_unstable();
    let poison_matches = |raw: &str| -> Result<usize> {
        let query_text = tokenizer.tokenize(raw).join(" ");
        let query = parser.parse_query(&query_text)?;
        Ok(searcher.search(&query, &Count)?)
    };
    Ok(QueryEvidence {
        query_count: QUERY_COUNT,
        correct_queries: correct,
        query_p50_us: u64::try_from(percentile(&latencies, 50))?,
        query_p95_us: u64::try_from(percentile(&latencies, 95))?,
        javascript_poison_matches: poison_matches(SCRIPT_POISON)?,
        style_poison_matches: poison_matches(STYLE_POISON)?,
        attribute_poison_matches: poison_matches(ATTRIBUTE_POISON)?,
    })
}

fn persistent_build(
    root: &Path,
    index_path: &Path,
    expected: usize,
) -> Result<PersistentOperationReport> {
    if index_path.exists() {
        fs::remove_dir_all(index_path)
            .with_context(|| format!("remove disposable index {}", index_path.display()))?;
    }
    fs::create_dir_all(index_path)?;
    let stores = identity_stores(root)?;
    let document_count = stores.iter().try_fold(0usize, |count, (_, store)| {
        Ok::<_, anyhow::Error>(count + store.list()?.len())
    })?;
    if document_count != expected {
        bail!("persistent build expected {expected} documents, found {document_count}");
    }
    let mut system = System::new().context("cannot read process memory on this computer")?;
    let baseline = current_rss(&mut system)?;
    let started = Instant::now();
    let schema = persistent_schema();
    let index = Index::create_in_dir(index_path, schema.clone())?;
    let mut writer = index.writer(50_000_000)?;
    let (passages, visible_bytes) = for_each_document(&stores, |meta, text| {
        add_persistent_passage(&mut writer, &schema, &meta, &text)
    })?;
    writer.commit()?;
    let elapsed_ms = u64::try_from(started.elapsed().as_millis())?;
    write_persistent_manifest(
        index_path,
        &PersistentManifest {
            schema_version: 1,
            documents: document_count,
            passages,
            visible_bytes,
        },
    )?;
    let post = current_rss(&mut system)?;
    let queries = persistent_query_evidence(&index, document_count)?;
    Ok(PersistentOperationReport {
        documents: document_count,
        passages,
        visible_bytes,
        elapsed_ms,
        rss_baseline_bytes: baseline,
        rss_post_operation_bytes: post,
        rss_delta_bytes: post.saturating_sub(baseline),
        authoritative_packages_read: document_count,
        queries,
    })
}

fn persistent_open(index_path: &Path) -> Result<PersistentOperationReport> {
    let manifest = read_persistent_manifest(index_path)?;
    let mut system = System::new().context("cannot read process memory on this computer")?;
    let baseline = current_rss(&mut system)?;
    let started = Instant::now();
    let index = Index::open_in_dir(index_path)?;
    let reader = index.reader()?;
    let _snapshot = reader.searcher();
    let elapsed_ms = u64::try_from(started.elapsed().as_millis())?;
    let post = current_rss(&mut system)?;
    let queries = persistent_query_evidence(&index, manifest.documents)?;
    Ok(PersistentOperationReport {
        documents: manifest.documents,
        passages: manifest.passages,
        visible_bytes: manifest.visible_bytes,
        elapsed_ms,
        rss_baseline_bytes: baseline,
        rss_post_operation_bytes: post,
        rss_delta_bytes: post.saturating_sub(baseline),
        authoritative_packages_read: 0,
        queries,
    })
}

fn persistent_replace(
    root: &Path,
    index_path: &Path,
    ordinal: usize,
) -> Result<PersistentReplaceReport> {
    let manifest = read_persistent_manifest(index_path)?;
    if ordinal >= manifest.documents {
        bail!("replacement document {ordinal} is outside the corpus");
    }
    let identity = ordinal % IDENTITY_COUNT.min(manifest.documents);
    let stores = identity_stores(root)?;
    let (_, store) = stores
        .iter()
        .find(|(candidate, _)| *candidate == identity)
        .ok_or_else(|| anyhow!("missing identity {identity}"))?;
    let meta = store
        .list()?
        .into_iter()
        .find(|meta| title_ordinal(&meta.title).ok() == Some(ordinal))
        .ok_or_else(|| anyhow!("missing document {ordinal}"))?;
    let visible = body_text(&store.read(&meta.id)?.body_html);
    assert_projection_safe(&visible)?;
    let tokenizer = DefaultTokenizer::new(Language::English);
    let tokens = tokenizer.tokenize(&visible);
    let schema = persistent_schema();
    let index = Index::open_in_dir(index_path)?;
    if index.schema() != schema {
        bail!("persistent index schema changed");
    }
    let key_field = schema.get_field("document_key")?;
    let key = format!("document-{ordinal:04}");
    let mut system = System::new().context("cannot read process memory on this computer")?;
    let baseline = current_rss(&mut system)?;
    let started = Instant::now();
    let mut writer = index.writer(50_000_000)?;
    writer.delete_term(Term::from_field_text(key_field, &key));
    let mut passages = 0usize;
    for (passage, chunk) in tokens.chunks(PASSAGE_TOKENS).enumerate() {
        add_persistent_passage(
            &mut writer,
            &schema,
            &PassageMeta {
                identity,
                document: ordinal,
                passage,
            },
            &chunk.join(" "),
        )?;
        passages += 1;
    }
    writer.commit()?;
    let elapsed_ms = u64::try_from(started.elapsed().as_millis())?;
    let post = current_rss(&mut system)?;
    let reader = index.reader()?;
    let searcher = reader.searcher();
    let query = TermQuery::new(
        Term::from_field_text(key_field, &key),
        IndexRecordOption::Basic,
    );
    let indexed_passages = searcher.search(&query, &Count)?;
    Ok(PersistentReplaceReport {
        document: ordinal,
        passages,
        stale_passages: indexed_passages.abs_diff(passages),
        elapsed_ms,
        rss_baseline_bytes: baseline,
        rss_post_operation_bytes: post,
        rss_delta_bytes: post.saturating_sub(baseline),
        authoritative_packages_read: 1,
    })
}

fn measure_search_engine(
    stores: Vec<(usize, DocumentStore)>,
    document_count: usize,
    baseline: u64,
    mut system: System,
) -> Result<VariantReport> {
    let started = Instant::now();
    let mut documents = Vec::new();
    let mut metadata = Vec::new();
    let (passages, visible_bytes) = for_each_document(&stores, |meta, text| {
        let id = u32::try_from(metadata.len()).context("too many passages")?;
        metadata.push(meta);
        documents.push(Bm25Document::new(id, text));
        Ok(())
    })?;
    let engine = SearchEngineBuilder::<u32, SearchTokenEmbedder>::with_documents(
        Language::English,
        documents,
    )
    .build();
    let build_ms = started.elapsed().as_millis();
    let post_index = current_rss(&mut system)?;
    let (latencies, correct_queries) = run_queries(
        |query| {
            engine
                .search(query, 1)
                .first()
                .map(|result| result.document.id)
        },
        &metadata,
    )?;
    let poison = |query: &str| engine.search(query, None).len();
    Ok(variant_report(
        "search-engine",
        document_count,
        passages,
        visible_bytes,
        baseline,
        post_index,
        build_ms,
        latencies,
        correct_queries,
        poison(SCRIPT_POISON),
        poison(STYLE_POISON),
        poison(ATTRIBUTE_POISON),
    ))
}

fn measure_scorer(
    stores: Vec<(usize, DocumentStore)>,
    document_count: usize,
    baseline: u64,
    mut system: System,
) -> Result<VariantReport> {
    let started = Instant::now();
    let mut total_tokens = 0usize;
    let mut passage_count = 0usize;
    let token_counter = DefaultTokenizer::new(Language::English);
    for_each_document(&stores, |_meta, text| {
        total_tokens += token_counter.tokenize(&text).len();
        passage_count += 1;
        Ok(())
    })?;
    let avgdl = total_tokens as f32 / passage_count.max(1) as f32;
    let embedder = EmbedderBuilder::<SearchTokenEmbedder>::with_avgdl(avgdl)
        .language_mode(Language::English)
        .build();
    let mut scorer = Scorer::<u32, u64>::new();
    let mut metadata = Vec::with_capacity(passage_count);
    let (passages, visible_bytes) = for_each_document(&stores, |meta, text| {
        let id = u32::try_from(metadata.len()).context("too many passages")?;
        scorer.upsert(&id, embedder.embed(&text));
        metadata.push(meta);
        Ok(())
    })?;
    let build_ms = started.elapsed().as_millis();
    let post_index = current_rss(&mut system)?;
    let (latencies, correct_queries) = run_queries(
        |query| {
            scorer
                .matches(&embedder.embed(query))
                .first()
                .map(|result| result.id)
        },
        &metadata,
    )?;
    let poison = |query: &str| scorer.matches(&embedder.embed(query)).len();
    Ok(variant_report(
        "scorer",
        document_count,
        passages,
        visible_bytes,
        baseline,
        post_index,
        build_ms,
        latencies,
        correct_queries,
        poison(SCRIPT_POISON),
        poison(STYLE_POISON),
        poison(ATTRIBUTE_POISON),
    ))
}

fn run_queries<F>(mut search: F, metadata: &[PassageMeta]) -> Result<(Vec<u128>, usize)>
where
    F: FnMut(&str) -> Option<u32>,
{
    let document_count = metadata.iter().map(|meta| meta.document).max().unwrap_or(0) + 1;
    let mut latencies = Vec::with_capacity(QUERY_COUNT);
    let mut correct = 0usize;
    for query_index in 0..QUERY_COUNT {
        let expected = (query_index * 37) % document_count;
        let query = format!("documenttarget{expected:04}");
        let started = Instant::now();
        let result = search(&query);
        latencies.push(started.elapsed().as_micros());
        let result = result.and_then(|id| metadata.get(id as usize));
        if result.is_some_and(|meta| meta.document == expected) {
            correct += 1;
        } else {
            eprintln!("probe {query} expected document {expected}, received {result:?}");
        }
    }
    Ok((latencies, correct))
}

#[allow(clippy::too_many_arguments)]
fn variant_report(
    variant: &str,
    documents: usize,
    passages: usize,
    visible_bytes: u64,
    baseline: u64,
    post_index: u64,
    build_ms: u128,
    mut latencies: Vec<u128>,
    correct_queries: usize,
    javascript_poison_matches: usize,
    style_poison_matches: usize,
    attribute_poison_matches: usize,
) -> VariantReport {
    latencies.sort_unstable();
    VariantReport {
        variant: variant.to_string(),
        documents,
        passages,
        visible_bytes,
        rss_baseline_bytes: baseline,
        rss_post_index_bytes: post_index,
        rss_delta_bytes: post_index.saturating_sub(baseline),
        build_ms,
        query_count: QUERY_COUNT,
        correct_queries,
        query_p50_us: percentile(&latencies, 50),
        query_p95_us: percentile(&latencies, 95),
        javascript_poison_matches,
        style_poison_matches,
        attribute_poison_matches,
    }
}

fn percentile(sorted: &[u128], percentile: usize) -> u128 {
    let index = ((sorted.len() - 1) * percentile).div_ceil(100);
    sorted[index]
}

fn run_isolated(root: &Path, corpus: CorpusSummary, count: usize) -> Result<DecisionReport> {
    let executable = std::env::current_exe()?;
    let mut variants = Vec::new();
    for variant in ["search-engine", "scorer"] {
        let output = Command::new(&executable)
            .arg("measure")
            .arg(root)
            .arg(variant)
            .arg(count.to_string())
            .output()
            .with_context(|| format!("launch isolated {variant} measurement"))?;
        if !output.status.success() {
            bail!(
                "{variant} child failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        variants.push(serde_json::from_slice::<VariantReport>(&output.stdout)?);
    }
    if variants.iter().any(|variant| {
        variant.documents != corpus.documents
            || variant.visible_bytes != corpus.visible_bytes
            || variant.passages != variants[0].passages
            || !variant.correct()
    }) {
        bail!("variant cardinality, projection, query, or poison evidence disagrees");
    }
    let persistent = run_persistent_isolated(root, count)?;
    if persistent.build.documents != corpus.documents
        || persistent.warm_open.documents != corpus.documents
        || persistent.build.passages != persistent.warm_open.passages
        || persistent.build.visible_bytes != corpus.visible_bytes
        || persistent.warm_open.authoritative_packages_read != 0
        || persistent.warm_open.queries.correct_queries != QUERY_COUNT
        || persistent.warm_open.queries.javascript_poison_matches != 0
        || persistent.warm_open.queries.style_poison_matches != 0
        || persistent.warm_open.queries.attribute_poison_matches != 0
        || persistent.replace.stale_passages != 0
    {
        bail!("persistent build, warm-open, replacement, query, or poison evidence disagrees");
    }
    let normative = count >= 2_000;
    let selected = variants
        .iter()
        .filter(|variant| variant.correct())
        .min_by_key(|variant| variant.rss_delta_bytes);
    let mut rationale = Vec::new();
    let (selected_variant, selected_backend, decision) = if !normative {
        rationale.push(format!(
            "{count} documents are below the required 2,000-document gate."
        ));
        (None, None, "insufficient-evidence".to_string())
    } else if let Some(selected) = selected {
        rationale.push(format!(
            "{} used the least steady incremental RSS: {} bytes.",
            selected.variant, selected.rss_delta_bytes
        ));
        let memory_ok = selected.rss_delta_bytes <= RSS_LIMIT_BYTES;
        let build_ok = selected.build_ms <= BUILD_LIMIT_MS;
        let query_ok = selected.query_p95_us <= QUERY_P95_LIMIT_US;
        rationale.push(format!("memory threshold passed: {memory_ok}"));
        rationale.push(format!("build threshold passed: {build_ok}"));
        rationale.push(format!("query threshold passed: {query_ok}"));
        if memory_ok && build_ok && query_ok {
            (
                Some(selected.variant.clone()),
                Some("in-memory-bm25".into()),
                "reconstructible-in-memory-eligible".to_string(),
            )
        } else {
            let persistent_rebuild_ok = persistent.build.elapsed_ms <= PERSISTENT_REBUILD_LIMIT_MS;
            let persistent_open_ok =
                persistent.warm_open.elapsed_ms <= PERSISTENT_WARM_OPEN_LIMIT_MS;
            let persistent_replace_ok =
                persistent.replace.elapsed_ms <= PERSISTENT_REPLACE_LIMIT_MS;
            let persistent_query_ok =
                persistent.warm_open.queries.query_p95_us <= u64::try_from(QUERY_P95_LIMIT_US)?;
            let persistent_rss_ok = persistent.build.rss_delta_bytes <= RSS_LIMIT_BYTES
                && persistent.warm_open.rss_delta_bytes <= RSS_LIMIT_BYTES;
            let persistent_disk_ok = persistent.index_bytes <= corpus.visible_bytes;
            rationale.push(format!(
                "persistent rebuild threshold passed: {persistent_rebuild_ok}"
            ));
            rationale.push(format!(
                "persistent warm-open threshold passed: {persistent_open_ok}"
            ));
            rationale.push(format!(
                "persistent replacement threshold passed: {persistent_replace_ok}"
            ));
            rationale.push(format!(
                "persistent query threshold passed: {persistent_query_ok}"
            ));
            rationale.push(format!(
                "persistent RSS threshold passed: {persistent_rss_ok}"
            ));
            rationale.push(format!(
                "persistent disk threshold passed: {persistent_disk_ok}"
            ));
            if persistent_rebuild_ok
                && persistent_open_ok
                && persistent_replace_ok
                && persistent_query_ok
                && persistent_rss_ok
                && persistent_disk_ok
            {
                (
                    Some(selected.variant.clone()),
                    Some(persistent.backend.clone()),
                    "persistent-tantivy-selected".to_string(),
                )
            } else {
                (
                    Some(selected.variant.clone()),
                    None,
                    "no-storage-backend-eligible".to_string(),
                )
            }
        }
    } else {
        bail!("no correct BM25 variant supplied complete evidence");
    };
    Ok(DecisionReport {
        schema_version: 1,
        generated_at: time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)?,
        machine_os: std::env::consts::OS.to_string(),
        machine_arch: std::env::consts::ARCH.to_string(),
        corpus,
        passage_tokens: PASSAGE_TOKENS,
        token_embedding: "rust-default-hasher-u64".to_string(),
        thresholds: Thresholds {
            maximum_rss_delta_bytes: RSS_LIMIT_BYTES,
            maximum_build_ms: BUILD_LIMIT_MS,
            maximum_query_p95_us: QUERY_P95_LIMIT_US,
            minimum_documents: 2_000,
            maximum_persistent_rebuild_ms: PERSISTENT_REBUILD_LIMIT_MS,
            maximum_persistent_warm_open_ms: PERSISTENT_WARM_OPEN_LIMIT_MS,
            maximum_persistent_replace_ms: PERSISTENT_REPLACE_LIMIT_MS,
            maximum_persistent_rss_delta_bytes: RSS_LIMIT_BYTES,
            maximum_persistent_index_to_visible_ratio: 1.0,
        },
        variants,
        persistent,
        selected_variant,
        selected_backend,
        decision,
        rationale,
    })
}

fn isolated_json<T>(arguments: &[String], label: &str) -> Result<T>
where
    T: for<'de> Deserialize<'de>,
{
    let output = Command::new(std::env::current_exe()?)
        .args(arguments)
        .output()
        .with_context(|| format!("launch isolated {label}"))?;
    if !output.status.success() {
        bail!(
            "{label} child failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    serde_json::from_slice(&output.stdout).with_context(|| format!("parse isolated {label}"))
}

fn run_persistent_isolated(root: &Path, count: usize) -> Result<PersistentReport> {
    let corpus_name = root
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| anyhow!("corpus root needs a file name"))?;
    let index = root.with_file_name(format!("{corpus_name}-tantivy-index"));
    let build: PersistentOperationReport = isolated_json(
        &[
            "persistent-build".into(),
            root.display().to_string(),
            index.display().to_string(),
            count.to_string(),
        ],
        "persistent build",
    )?;
    let warm_open: PersistentOperationReport = isolated_json(
        &["persistent-open".into(), index.display().to_string()],
        "persistent warm open",
    )?;
    let replace: PersistentReplaceReport = isolated_json(
        &[
            "persistent-replace".into(),
            root.display().to_string(),
            index.display().to_string(),
            "0".into(),
        ],
        "persistent replacement",
    )?;
    Ok(PersistentReport {
        backend: "tantivy-0.26.1".into(),
        index_bytes: directory_bytes(&index)?,
        build,
        warm_open,
        replace,
        comparison: PersistentComparison {
            in_memory: "rejected-rss-and-rebuild-budgets".into(),
            bespoke_persistence: "rejected-search-engine-reimplementation".into(),
            rationale: "Tantivy supplies durable atomic commits, deletion segments, positional phrase data, memory-mapped reopen, and corruption errors; a minimal persisted bm25 scorer would need to reimplement those facilities before it could satisfy the same lifecycle contract.".into(),
        },
    })
}

fn write_report(report: &DecisionReport, json: &Path, markdown: &Path) -> Result<()> {
    if let Some(parent) = json.parent() {
        fs::create_dir_all(parent)?;
    }
    if let Some(parent) = markdown.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(json, format!("{}\n", serde_json::to_string_pretty(report)?))?;
    let mut table = String::new();
    for variant in &report.variants {
        table.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} / {} | {} |\n",
            variant.variant,
            variant.passages,
            variant.rss_delta_bytes,
            variant.build_ms,
            variant.query_p95_us,
            variant.correct_queries,
            variant.query_count,
            variant.javascript_poison_matches
        ));
    }
    let rationale = report
        .rationale
        .iter()
        .map(|line| format!("- {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(
        markdown,
        format!(
            "# Document-search storage spike\n\n\
             - Documents: {} across {} identities\n\
             - Visible text: {} bytes\n\
             - Package data: {} bytes\n\
             - Passage size: {} tokens\n\
             - Token embedding: {}\n\
             - Decision: **{}**\n\n\
             - Selected backend: **{}**\n\n\
             | Variant | Passages | RSS delta (bytes) | Build (ms) | Query p95 (µs) | Correct probes | JavaScript matches |\n\
             |---|---:|---:|---:|---:|---:|---:|\n{}\n\
             ## Persistent candidate\n\n\
             - Backend: {}\n\
             - Index on disk: {} bytes\n\
             - Exceptional full rebuild: {} ms; RSS delta {} bytes\n\
             - Ordinary warm reopen: {} ms; query p95 {} µs; RSS delta {} bytes; authoritative packages read {}\n\
             - One-document replacement commit: {} ms; RSS delta {} bytes; stale passages {}\n\
             - Bespoke persistence assessment: {}\n\n\
             ## Decision rationale\n\n{}\n\n\
             The benchmark is implemented entirely in Rust. Search input is Papyrus's canonical visible-text projection; script/style subtrees and attribute values are excluded before tokenization.\n",
            report.corpus.documents,
            report.corpus.identities,
            report.corpus.visible_bytes,
            report.corpus.package_bytes,
            report.passage_tokens,
            report.token_embedding,
            report.decision,
            report.selected_backend.as_deref().unwrap_or("none"),
            table,
            report.persistent.backend,
            report.persistent.index_bytes,
            report.persistent.build.elapsed_ms,
            report.persistent.build.rss_delta_bytes,
            report.persistent.warm_open.elapsed_ms,
            report.persistent.warm_open.queries.query_p95_us,
            report.persistent.warm_open.rss_delta_bytes,
            report.persistent.warm_open.authoritative_packages_read,
            report.persistent.replace.elapsed_ms,
            report.persistent.replace.rss_delta_bytes,
            report.persistent.replace.stale_passages,
            report.persistent.comparison.bespoke_persistence,
            rationale
        ),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ut_pap_529_projection_and_bm25_exclude_javascript() {
        // CONFORMANCE: REQ-PAP-296 / UT-PAP-529
        // COUNTEREXAMPLE: inert script/style/handler text becomes a BM25 result or visible prose vanishes.
        let html = format!(
            "<p>visibleanchor road map</p><script>{SCRIPT_POISON}</script>\
             <style>{STYLE_POISON}</style><button onclick=\"{ATTRIBUTE_POISON}()\">Visible button</button>"
        );
        let visible = body_text(&html);
        assert!(visible.contains("visibleanchor"));
        assert!(visible.contains("Visible button"));
        assert_projection_safe(&visible).unwrap();
        let engine = SearchEngineBuilder::<u32>::with_corpus(Language::English, [visible]).build();
        assert_eq!(engine.search("visibleanchor", None).len(), 1);
        assert!(engine.search(SCRIPT_POISON, None).is_empty());
        assert!(engine.search(STYLE_POISON, None).is_empty());
        assert!(engine.search(ATTRIBUTE_POISON, None).is_empty());
    }

    #[test]
    fn ut_pap_530_normative_plan_has_exact_realistic_tiers() {
        // CONFORMANCE: REQ-PAP-298 / UT-PAP-530
        // COUNTEREXAMPLE: the selected token embedder collides in the normative 2,000-target vocabulary.
        // COUNTEREXAMPLE: a size tier or identity is underrepresented, or document targets collide.
        let plan = corpus_plan(2_000);
        assert_eq!(plan.len(), 2_000);
        assert_eq!(
            plan.iter().filter(|item| item.tier == "ordinary").count(),
            1_800
        );
        assert_eq!(plan.iter().filter(|item| item.tier == "long").count(), 180);
        assert_eq!(
            plan.iter().filter(|item| item.tier == "very-large").count(),
            20
        );
        for identity in 0..IDENTITY_COUNT {
            assert_eq!(
                plan.iter().filter(|item| item.identity == identity).count(),
                DOCUMENTS_PER_IDENTITY
            );
        }
        assert!(plan
            .iter()
            .take(ORDINARY_COUNT)
            .all(|item| item.minimum_visible_bytes >= ORDINARY_BYTES));
        assert!(plan
            .iter()
            .skip(ORDINARY_COUNT)
            .take(LONG_COUNT)
            .all(|item| item.minimum_visible_bytes >= LONG_BYTES));
        assert!(plan
            .iter()
            .skip(ORDINARY_COUNT + LONG_COUNT)
            .all(|item| item.minimum_visible_bytes >= VERY_LARGE_BYTES));
        let aggregate: usize = plan.iter().map(|item| item.minimum_visible_bytes).sum();
        assert_eq!(aggregate, 144_834_560);

        let targets = (0..2_000)
            .map(|ordinal| format!("documenttarget{ordinal:04}"))
            .collect::<Vec<_>>();
        let selected_hashes = targets
            .iter()
            .map(|target| <SearchTokenEmbedder as bm25::TokenEmbedder>::embed(target))
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(selected_hashes.len(), targets.len());
        let rejected_64 = targets
            .iter()
            .map(|target| <u64 as bm25::TokenEmbedder>::embed(target))
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(rejected_64.len(), 1_504);
        assert_eq!(
            <u32 as bm25::TokenEmbedder>::embed("documenttarget0074"),
            <u32 as bm25::TokenEmbedder>::embed("documenttarget0198")
        );
    }
}
