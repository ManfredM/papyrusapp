#!/usr/bin/env node
// Generates and checks SHA-384 SRI integrity manifest for web/ runtime assets,
// stages papyrus_web_wasm.wasm, and (--assemble-app) assembles the full
// Signal Papyrus Web app into gitignored web/dist/ with CSP-safe externalized
// boot scripts (REQ-PAP-444, REQ-PAP-447, UT-PAP-1146, UT-PAP-1155).
import { createHash } from 'node:crypto';
import {
  copyFileSync, cpSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync,
  writeFileSync,
} from 'node:fs';
import { join, resolve } from 'node:path';

const ROOT = resolve(import.meta.dirname, '..');
const WEB_DIR = join(ROOT, 'web');
const STATIC_DIR = join(ROOT, 'static');
const DIST_DIR = join(WEB_DIR, 'dist');
const MANIFEST_PATH = join(WEB_DIR, 'sri-manifest.json');
const FILES = [
  'boot.js',
  'browser-media.js',
  'canvas-script-runner.js',
  'core-worker.js',
  'index.html',
  'key-custody.js',
  'llm-driver.js',
  'qr-svg.js',
  'style-preview-host-boot.js',
  'style-specimen-bridge.js',
  'tab-coordinator.js',
  'vault-sync.js',
  'web-app-adapter.js',
  'web-cloud-ui.js',
  'web-transport.js',
];

const STRICT_APP_CSP =
  "default-src 'self'; script-src 'self' 'wasm-unsafe-eval' blob:; style-src 'self' 'unsafe-inline' data:; font-src 'self' data:; img-src 'self' data: blob:; connect-src 'self' https:; worker-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'";

function sri384(bytes) {
  return 'sha384-' + createHash('sha384').update(bytes).digest('base64');
}

function buildManifest() {
  const assets = {};
  for (const name of FILES) {
    const data = readFileSync(join(WEB_DIR, name));
    assets[name] = {
      bytes: data.length,
      integrity: sri384(data),
    };
  }
  return { schema: 1, assets };
}

function stageWasmBinary() {
  const candidates = [
    process.env.PAPYRUS_WEB_WASM_PATH,
    process.env.CARGO_TARGET_DIR
      ? join(process.env.CARGO_TARGET_DIR, 'wasm32-unknown-unknown', 'release', 'papyrus_web_wasm.wasm')
      : null,
    join(ROOT, 'crates', 'papyrus-web-wasm', 'target', 'wasm32-unknown-unknown', 'release', 'papyrus_web_wasm.wasm'),
  ].filter(Boolean);
  const found = candidates.find((candidate) => existsSync(candidate));
  if (!found) {
    console.error(`papyrus_web_wasm.wasm not found in: ${candidates.join(', ')}`);
    process.exit(1);
  }
  mkdirSync(DIST_DIR, { recursive: true });
  copyFileSync(found, join(DIST_DIR, 'papyrus_web_wasm.wasm'));
}

function copyStaticRuntime(distDir = DIST_DIR) {
  mkdirSync(distDir, { recursive: true });
  for (const name of readdirSync(STATIC_DIR)) {
    if (name === 'features' || name === 'index.html' || name === 'design.html') continue;
    const src = join(STATIC_DIR, name);
    const dst = join(distDir, name);
    const st = statSync(src);
    if (st.isDirectory()) {
      rmSync(dst, { recursive: true, force: true });
      cpSync(src, dst, { recursive: true });
    } else {
      copyFileSync(src, dst);
    }
  }
  const stateRuntimeSrc = join(STATIC_DIR, 'document-state-runtime.js');
  if (existsSync(stateRuntimeSrc)) {
    copyFileSync(stateRuntimeSrc, join(distDir, 'style-specimen-state.js'));
  }
  const bundleSrcPath = join(STATIC_DIR, 'inline-editor-bundle.js');
  const inlineRuntimePath = join(STATIC_DIR, 'inline-document-editor.js');
  const tokensPath = join(STATIC_DIR, 'tokens.css');
  const componentsPath = join(STATIC_DIR, 'components.css');
  const signalPath = join(STATIC_DIR, 'signal-components.js');
  if (existsSync(bundleSrcPath) && existsSync(inlineRuntimePath) && existsSync(tokensPath) && existsSync(componentsPath) && existsSync(signalPath)) {
    const bundleSrc = readFileSync(bundleSrcPath, 'utf8');
    const inlineAssets = {
      tokens: readFileSync(tokensPath, 'utf8'),
      components: readFileSync(componentsPath, 'utf8'),
      signal: readFileSync(signalPath, 'utf8'),
      runtime: readFileSync(inlineRuntimePath, 'utf8'),
    };
    writeFileSync(
      join(distDir, 'inline-document-editor.js'),
      `${bundleSrc}\nPapyrusInlineAssets.assets=${JSON.stringify(inlineAssets)};\n`,
    );
  }
  const fontsSrc = join(ROOT, 'design-system', 'fonts');
  if (existsSync(fontsSrc)) {
    const fontsDst = join(distDir, 'fonts');
    rmSync(fontsDst, { recursive: true, force: true });
    cpSync(fontsSrc, fontsDst, { recursive: true });
  }
}

export function assembleFullWebApp({ distDir = DIST_DIR } = {}) {
  copyStaticRuntime(distDir);
  const webOut = join(distDir, 'web');
  mkdirSync(webOut, { recursive: true });
  for (const file of readdirSync(WEB_DIR)) {
    if (file.endsWith('.js')) {
      copyFileSync(join(WEB_DIR, file), join(webOut, file));
    }
  }

  const shipmentPath = join(ROOT, 'designs', 'shipment.json');
  if (existsSync(shipmentPath)) {
    const shipment = JSON.parse(readFileSync(shipmentPath, 'utf8'));
    const designsOut = join(webOut, 'designs');
    mkdirSync(designsOut, { recursive: true });
    const manifest = [];
    for (const entry of Array.isArray(shipment.styles) ? shipment.styles : []) {
      const key = String(entry?.key || '').trim();
      if (!key) continue;
      const srcDir = join(ROOT, 'designs', key);
      const cssSrc = join(srcDir, 'styles.css');
      const yamlSrc = join(srcDir, 'design.yaml');
      if (!existsSync(cssSrc) || !existsSync(yamlSrc)) continue;
      const meta = JSON.parse(readFileSync(yamlSrc, 'utf8'));
      const styleOutDir = join(designsOut, key);
      mkdirSync(styleOutDir, { recursive: true });
      copyFileSync(cssSrc, join(styleOutDir, 'styles.css'));
      manifest.push({
        name: key,
        label: String(meta.label || key),
        description: String(meta.description || ''),
        baseVersion: Number(entry.savedVersion) || 1,
      });
    }
    writeFileSync(join(designsOut, 'manifest.json'), JSON.stringify(manifest, null, 2) + '\n');

    let exampleHtml = '';
    const wcRel = String(shipment.workspaceContent || 'workspace-content.json').trim();
    const wcPath = join(ROOT, 'designs', wcRel);
    if (existsSync(wcPath)) {
      try {
        const wc = JSON.parse(readFileSync(wcPath, 'utf8'));
        if (typeof wc?.exampleHtml === 'string' && wc.exampleHtml.trim()) {
          exampleHtml = wc.exampleHtml.trim();
        }
      } catch (_) {}
    }
    if (!exampleHtml) {
      const fallbackPath = join(STATIC_DIR, 'design-workspace-sample.html');
      if (existsSync(fallbackPath)) {
        const raw = readFileSync(fallbackPath, 'utf8');
        const bodyMatch = /<body[^>]*>([\s\S]*)<\/body>/i.exec(raw);
        exampleHtml = (bodyMatch ? bodyMatch[1] : raw).trim();
      }
    }
    if (exampleHtml) {
      writeFileSync(join(designsOut, 'example.html'), exampleHtml + '\n');
    }
  }

  let html = readFileSync(join(STATIC_DIR, 'index.html'), 'utf8');
  // Externalize executable inline <script>...</script> blocks so strict CSP
  // ('self' 'wasm-unsafe-eval', zero 'unsafe-inline') executes cleanly.
  let inlineIdx = 0;
  html = html.replace(/<script(?![^>]*\b(?:src=|type=))[^>]*>([\s\S]*?)<\/script>/gi, (_m, code) => {
    const outName = `inline-boot-${inlineIdx++}.js`;
    writeFileSync(join(webOut, outName), code.trim() + '\n');
    return `<script src="/web/${outName}"></script>`;
  });

  // Insert strict CSP meta right after <meta name="viewport"...>
  html = html.replace(
    /(<meta name="viewport"[^>]*>)/i,
    `$1\n<meta http-equiv="Content-Security-Policy" content="${STRICT_APP_CSP}">`,
  );

  const webScripts = [
    '/web/key-custody.js',
    '/web/browser-media.js',
    '/web/tab-coordinator.js',
    '/web/qr-svg.js',
    '/web/vault-sync.js',
    '/web/llm-driver.js',
    '/web/web-transport.js',
    '/web/web-app-adapter.js',
    '/web/web-cloud-ui.js',
    '/web/boot.js',
  ].map((s) => `<script src="${s}"></script>`).join('\n');

  html = html.replace(
    '<script src="/api-client.js"></script>',
    `${webScripts}\n<script src="/api-client.js"></script>`,
  );

  writeFileSync(join(distDir, 'index.html'), html);
  console.log(`assembled full Signal Papyrus Web app into ${distDir} (${inlineIdx} externalized inline script(s))`);
}

const isCli = process.argv[1] && resolve(process.argv[1]) === resolve(import.meta.dirname, 'build-web-bundle.mjs');
if (isCli) {
  const args = process.argv.slice(2);
  const checkOnly = args.includes('--check');
  const stageWasm = args.includes('--stage-wasm');
  const assembleApp = args.includes('--assemble-app');

  if (stageWasm) stageWasmBinary();
  if (assembleApp) assembleFullWebApp();

  const manifest = buildManifest();
  const rendered = JSON.stringify(manifest, null, 2) + '\n';

  if (checkOnly) {
    if (!existsSync(MANIFEST_PATH)) {
      console.error('web/sri-manifest.json is missing; run node web/build-web-bundle.mjs');
      process.exit(1);
    }
    const current = readFileSync(MANIFEST_PATH, 'utf8');
    if (current !== rendered) {
      console.error('web/sri-manifest.json is stale; run node web/build-web-bundle.mjs');
      process.exit(1);
    }
    console.log(`ok web/sri-manifest.json (${FILES.length} assets verified)`);
  } else {
    writeFileSync(MANIFEST_PATH, rendered);
    console.log(`wrote web/sri-manifest.json (${FILES.length} assets)`);
  }
}
