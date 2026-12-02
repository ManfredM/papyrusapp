import assert from 'node:assert/strict';
import { execFile, spawn } from 'node:child_process';
import { promisify } from 'node:util';
import { access, readFile, readdir } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const execFileAsync = promisify(execFile);
const ROOT = fileURLToPath(new URL('..', import.meta.url));
const EXPECTED_ARGS = [
  'stdio',
  '--read-only',
  '--toolsets=repos,issues,pull_requests,actions',
];

async function packageFiles(directory = ROOT, prefix = '') {
  const files = [];
  for (const entry of await readdir(directory, { withFileTypes: true })) {
    const relative = path.posix.join(prefix, entry.name);
    if (entry.isDirectory()) files.push(...await packageFiles(path.join(directory, entry.name), relative));
    else files.push(relative);
  }
  return files.sort();
}

function startMcp(binary, args) {
  const child = spawn(binary, args, {
    env: { GITHUB_PERSONAL_ACCESS_TOKEN: 'papyrus-protocol-sentinel-not-a-token' },
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  child.stdout.setEncoding('utf8');
  child.stderr.setEncoding('utf8');
  let output = '';
  let errors = '';
  let nextId = 0;
  const pending = new Map();
  child.stderr.on('data', chunk => { errors += chunk; });
  child.stdout.on('data', chunk => {
    output += chunk;
    let newline;
    while ((newline = output.indexOf('\n')) >= 0) {
      const line = output.slice(0, newline).trim();
      output = output.slice(newline + 1);
      if (!line) continue;
      const message = JSON.parse(line);
      const waiter = pending.get(message.id);
      if (waiter) {
        clearTimeout(waiter.timer);
        pending.delete(message.id);
        waiter.resolve(message);
      }
    }
  });
  child.once('exit', (code, signal) => {
    for (const waiter of pending.values()) {
      clearTimeout(waiter.timer);
      waiter.reject(new Error(`official GitHub MCP exited ${code ?? signal}: ${errors}`));
    }
    pending.clear();
  });
  const send = (method, params = {}) => {
    const id = ++nextId;
    const response = new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        pending.delete(id);
        reject(new Error(`timed out waiting for ${method}: ${errors}`));
      }, 10_000);
      pending.set(id, { resolve, reject, timer });
    });
    child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id, method, params })}\n`);
    return response;
  };
  const notify = (method, params = {}) => {
    child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', method, params })}\n`);
  };
  return { child, errors: () => errors, notify, send };
}

// CONFORMANCE: REQ-PAP-226 / UT-PAP-248
// COUNTEREXAMPLE: an example needs rewritten core fields, loses progressive Skill resources, embeds a secret, or registers a nonstandard launch.
test('UT-PAP-248: GitHub package core files, Skill, references, and credential declaration are exact', async () => {
  const manifest = JSON.parse(await readFile(path.join(ROOT, 'plugin.json'), 'utf8'));
  const registration = JSON.parse(await readFile(path.join(ROOT, 'mcp.json'), 'utf8'));
  assert.equal(manifest.$schema, 'https://agent-plugins.org/schemas/1.0.0/plugin.schema.json');
  assert.equal(manifest.name, 'github-tools');
  assert.equal(manifest.version, '2.0.0');
  assert.deepEqual(manifest.extensions['com.papyrus.app'].credentials, [{
    server: 'github',
    id: 'github-personal-access-token',
    label: 'GitHub personal access token',
    description: "A fine-grained token used only by GitHub's official local MCP server.",
    required: true,
    target_env: 'GITHUB_PERSONAL_ACCESS_TOKEN',
  }]);
  assert.deepEqual(registration, {
    $schema: 'https://agent-plugins.org/schemas/1.0.0/mcp.schema.json',
    mcpServers: {
      github: { type: 'stdio', command: 'github-mcp-server', args: EXPECTED_ARGS },
    },
  });
  assert.doesNotMatch(`${JSON.stringify(manifest)}${JSON.stringify(registration)}`, /papyrus-protocol-sentinel|keychain-account|papyrus\.ya?ml/i);

  const skill = await readFile(path.join(ROOT, 'skills/github-review/SKILL.md'), 'utf8');
  assert.match(skill, /^---\nname: github-review\ndescription: .+\nlicense: AGPL-3\.0-only\ncompatibility: .+\nmetadata:\n  owner: github-tools\n  mode: read-only\n---\n/);
  assert.match(skill, /references\/review-checklist\.md/);
  assert.match(skill, /references\/issue-triage\.md/);
  for (const reference of ['review-checklist.md', 'issue-triage.md']) {
    assert.ok((await readFile(path.join(ROOT, 'skills/github-review/references', reference), 'utf8')).length > 100);
  }
});

// CONFORMANCE: REQ-PAP-226 / UT-PAP-253
// COUNTEREXAMPLE: a fictional GitHub server or repository fixture remains, registration permits writes, uses the wrong token name, or the official binary cannot advertise bounded read tools.
test('UT-PAP-253: GitHub Skill composes the official read-only MCP server without a fixture substitute', { timeout: 20_000 }, async t => {
  const files = await packageFiles();
  assert.deepEqual(files, [
    'README.md',
    'mcp.json',
    'plugin.json',
    'skills/github-review/SKILL.md',
    'skills/github-review/references/issue-triage.md',
    'skills/github-review/references/review-checklist.md',
    'tests/github-tools.test.mjs',
  ]);

  const documentation = await readFile(path.join(ROOT, 'README.md'), 'utf8');
  const skill = await readFile(path.join(ROOT, 'skills/github-review/SKILL.md'), 'utf8');
  const publicText = `${documentation}\n${skill}\n${await readFile(path.join(ROOT, 'plugin.json'), 'utf8')}\n${await readFile(path.join(ROOT, 'mcp.json'), 'utf8')}`;
  assert.match(documentation, /github\.com\/github\/github-mcp-server/);
  assert.match(documentation, /v1\.8\.0/);
  assert.match(documentation, /fine-grained personal access token/i);
  assert.match(documentation, /contents[^\n]+read-only/i);
  assert.match(skill, /get_file_contents/);
  assert.match(skill, /issue_read/);
  assert.match(skill, /pull_request_read/);
  assert.match(skill, /actions_(?:get|list)/);
  assert.doesNotMatch(publicText, /repository_overview|list_recent_commits|fixture-secret|GITHUB_API_KEY/);

  const binary = process.env.GITHUB_MCP_SERVER_BIN;
  if (!binary) {
    t.skip('set GITHUB_MCP_SERVER_BIN to the verified official v1.8.0 executable for live protocol evidence');
    return;
  }
  await access(binary);
  const version = await execFileAsync(binary, ['--version']);
  assert.match(`${version.stdout}${version.stderr}`, /1\.8\.0/);

  const server = startMcp(binary, EXPECTED_ARGS);
  try {
    const initialized = await server.send('initialize', {
      protocolVersion: '2025-06-18',
      capabilities: {},
      clientInfo: { name: 'papyrus-conformance', version: '1.0.0' },
    });
    assert.equal(initialized.result.serverInfo.name, 'github-mcp-server');
    server.notify('notifications/initialized');
    const listed = await server.send('tools/list');
    const names = listed.result.tools.map(tool => tool.name);
    for (const representative of ['get_file_contents', 'issue_read', 'pull_request_read', 'actions_get', 'actions_list']) {
      assert.ok(names.includes(representative), `${representative} was not advertised`);
    }
    assert.ok(listed.result.tools.length > 5);
    for (const tool of listed.result.tools) {
      assert.equal(tool.annotations?.readOnlyHint, true, `${tool.name} is not annotated read-only`);
      assert.notEqual(tool.annotations?.destructiveHint, true, `${tool.name} is annotated destructive`);
    }
    assert.doesNotMatch(server.errors(), /papyrus-protocol-sentinel-not-a-token/);
  } finally {
    server.child.kill('SIGTERM');
  }
});
