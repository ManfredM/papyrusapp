// Browser hosted LLM streaming turn driver for Papyrus Web
// (REQ-PAP-447, DET-PAP-469, issue #1952).
// Enforces WASM Privacy Shield downgrade guards, retrieves browser-local API
// keys from key custody, streams via direct CORS or /v1/relay/model fallback,
// and outputs NDJSON lines compatible with static/features/authoring.js.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusWebLlmDriver = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  const encoder = new TextEncoder();
  const decoder = new TextDecoder();

  const PROVIDER_ENDPOINTS = {
    openai: 'https://api.openai.com/v1/chat/completions',
    anthropic: 'https://api.anthropic.com/v1/messages',
    google: 'https://generativelanguage.googleapis.com/v1beta/openai/chat/completions',
    gemini: 'https://generativelanguage.googleapis.com/v1beta/openai/chat/completions',
    xai: 'https://api.x.ai/v1/chat/completions',
    moonshot: 'https://api.moonshot.ai/v1/chat/completions',
    deepseek: 'https://api.deepseek.com/chat/completions',
    'ollama-cloud': 'https://ollama.com/v1/chat/completions',
  };

  const PROVIDER_REGIONAL_ENDPOINTS = {
    openai: {
      global: { url: 'https://api.openai.com/v1/chat/completions', inferenceGeo: null },
      us: { url: 'https://us.api.openai.com/v1/chat/completions', inferenceGeo: null },
      eu: { url: 'https://eu.api.openai.com/v1/chat/completions', inferenceGeo: null },
      au: { url: 'https://au.api.openai.com/v1/chat/completions', inferenceGeo: null },
      in: { url: 'https://in.api.openai.com/v1/chat/completions', inferenceGeo: null },
      jp: { url: 'https://jp.api.openai.com/v1/chat/completions', inferenceGeo: null },
    },
    xai: {
      global: { url: 'https://api.x.ai/v1/chat/completions', inferenceGeo: null },
      us: { url: 'https://us.api.x.ai/v1/chat/completions', inferenceGeo: null },
      eu: { url: 'https://eu-west-1.api.x.ai/v1/chat/completions', inferenceGeo: null },
    },
    anthropic: {
      global: { url: 'https://api.anthropic.com/v1/messages', inferenceGeo: null },
      us: { url: 'https://api.anthropic.com/v1/messages', inferenceGeo: 'us' },
    },
    moonshot: {
      global: { url: 'https://api.moonshot.ai/v1/chat/completions', inferenceGeo: null },
      cn: { url: 'https://api.moonshot.cn/v1/chat/completions', inferenceGeo: null },
    },
  };

  function resolveProviderEndpoint(provider, endpointRegion = null) {
    if (!Object.prototype.hasOwnProperty.call(PROVIDER_ENDPOINTS, provider)) {
      throw new Error(`Unsupported provider on Papyrus Web: ${provider}`);
    }
    const region = endpointRegion == null ? 'global' : String(endpointRegion).trim();
    if (!region || region === 'global') {
      return { url: PROVIDER_ENDPOINTS[provider], inferenceGeo: null };
    }
    const table = Object.prototype.hasOwnProperty.call(PROVIDER_REGIONAL_ENDPOINTS, provider)
      ? PROVIDER_REGIONAL_ENDPOINTS[provider]
      : null;
    if (!table || !Object.prototype.hasOwnProperty.call(table, region)) {
      throw new Error(`Unsupported endpoint region '${region}' for provider '${provider}'`);
    }
    return table[region];
  }

  const DEFAULT_ROUTED_MODEL = {
    openai: 'gpt-5.6-sol',
    anthropic: 'claude-sonnet-5-5',
    gemini: 'gemini-4-flash',
    google: 'gemini-4-flash',
    xai: 'grok-3',
    moonshot: 'kimi-k3',
    deepseek: 'deepseek-v4-pro',
    'ollama-cloud': 'gpt-oss:120b',
  };

  function providerForModelRef(modelRef) {
    const raw = String(modelRef || '').trim();
    if (!raw) return { provider: 'openai', model: 'gpt-4o-mini' };
    const slash = raw.indexOf('/');
    const colon = raw.indexOf(':');
    const sep = slash > 0 ? slash : (colon > 0 ? colon : -1);
    if (sep !== -1) {
      const prov = raw.slice(0, sep).toLowerCase();
      const rawModel = raw.slice(sep + 1) || DEFAULT_ROUTED_MODEL[prov] || 'gpt-4o-mini';
      return {
        provider: prov,
        model: rawModel === 'auto' ? (DEFAULT_ROUTED_MODEL[prov] || 'gpt-4o-mini') : rawModel,
      };
    }
    return { provider: raw.toLowerCase(), model: raw };
  }

  function buildSystemPrompt(doc) {
    const title = String(doc?.title || 'Untitled document');
    const design = String(doc?.design || 'plain');
    const bodyHtml = String(doc?.body_html || '');
    return [
      'You are Papyrus, a collaborative writing and document design assistant.',
      `Current document title: ${JSON.stringify(title)} (style: ${design}).`,
      'Current document body HTML:',
      bodyHtml || '(empty document)',
      '',
      'When the user asks you to write, draft, edit, expand, or rewrite the document:',
      '1. Output the COMPLETE updated document body HTML fragment inside <papyrus-document>...</papyrus-document> tags (semantic HTML elements like <h1>, <h2>, <p>, <ul>, <blockquote>; omit <html>/<head>/<body> wrappers).',
      '2. After </papyrus-document>, write a brief conversational summary of what you wrote or changed.',
      'For questions or feedback that do not modify the document, reply normally without <papyrus-document> tags.',
    ].join('\n');
  }

  function buildProviderRequest(provider, model, prompt, apiKey, history = [], systemPrompt = '', thinking = null, endpointRegion = null) {
    const resolved = resolveProviderEndpoint(provider, endpointRegion);
    const messages = [
      ...history.map((m) => ({ role: m.role === 'assistant' ? 'assistant' : 'user', content: String(m.text || m.content || '') })),
      { role: 'user', content: String(prompt || '') },
    ];
    const cleanThinking = typeof thinking === 'string' && thinking.trim() ? thinking.trim().toLowerCase() : null;
    if (provider === 'anthropic') {
      return {
        url: resolved.url,
        headers: {
          'Content-Type': 'application/json',
          'x-api-key': apiKey,
          'anthropic-version': '2023-06-01',
          'anthropic-dangerous-direct-browser-access': 'true',
        },
        body: {
          model,
          max_tokens: 4096,
          stream: true,
          ...(systemPrompt ? { system: systemPrompt } : {}),
          ...(resolved.inferenceGeo ? { inference_geo: resolved.inferenceGeo } : {}),
          ...(cleanThinking && cleanThinking !== 'none' ? {
            thinking: { type: 'adaptive' },
            output_config: { effort: cleanThinking },
          } : {}),
          messages,
        },
      };
    }
    const url = resolved.url;
    const allMessages = systemPrompt
      ? [{ role: 'system', content: systemPrompt }, ...messages]
      : messages;
    return {
      url,
      headers: {
        'Content-Type': 'application/json',
        Authorization: `Bearer ${apiKey}`,
      },
      body: {
        model,
        stream: true,
        ...(provider !== 'ollama-cloud' && cleanThinking && cleanThinking !== 'none'
          ? { reasoning_effort: cleanThinking }
          : {}),
        messages: allMessages,
      },
    };
  }

  function ndjsonResponse(events, status = 200) {
    const body = events.map((e) => JSON.stringify(e) + '\n').join('');
    return new Response(body, {
      status,
      headers: { 'Content-Type': 'application/x-ndjson' },
    });
  }

  function extractDeltaText(provider, payload) {
    if (!payload || typeof payload !== 'object') return '';
    if (provider === 'anthropic') {
      if (payload.type === 'content_block_delta' && payload.delta?.type === 'text_delta') {
        return payload.delta.text || '';
      }
      if (Array.isArray(payload.content)) {
        return payload.content.map((c) => c.text || '').join('');
      }
      return '';
    }
    const choice = Array.isArray(payload.choices) ? payload.choices[0] : null;
    if (choice?.delta?.content) return choice.delta.content;
    if (choice?.message?.content) return choice.message.content;
    return '';
  }

  async function callWithOptionalRelay({ url, headers, body, relayOrigin, useRelay, fetchImpl }) {
    const bodyText = JSON.stringify(body);
    if (!useRelay) {
      try {
        return await fetchImpl(url, { method: 'POST', headers, body: bodyText });
      } catch (err) {
        if (!relayOrigin) throw err;
      }
    }
    if (!relayOrigin) {
      return fetchImpl(url, { method: 'POST', headers, body: bodyText });
    }
    const relayBase = String(relayOrigin).replace(/\/+$/, '');
    return fetchImpl(`${relayBase}/v1/relay/model`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ url, method: 'POST', headers, body }),
    });
  }

  async function streamChatTurn({
    docId,
    requestBody = {},
    coordinator,
    getApiKey,
    resolveAutoModel = null,
    onDocumentUpdated = null,
    relayOrigin = null,
    useRelay = false,
    endpointRegion = null,
    getEndpointRegion = null,
    fetchImpl = (...args) => globalThis.fetch(...args),
  }) {
    const requestedRef = requestBody.model_choice?.model || requestBody.model;
    const route = requestBody.model_choice?.route || requestBody.route || null;
    const thinking = requestBody.model_choice?.thinking || requestBody.thinking || null;
    const rawRefStr = String(requestedRef || '').trim();
    const { provider: parsedProv, model: parsedModel } = providerForModelRef(requestedRef);
    const provider = String(requestBody.provider || parsedProv || 'openai').toLowerCase();
    if (!Object.prototype.hasOwnProperty.call(PROVIDER_ENDPOINTS, provider)) {
      return ndjsonResponse([
        {
          type: 'error',
          code: 'unsupported_provider',
          message: `Unsupported provider on Papyrus Web: ${provider}`,
        },
      ], 400);
    }
    let model = String(requestBody.model_id || parsedModel || DEFAULT_ROUTED_MODEL[provider] || 'gpt-4o-mini');
    if ((rawRefStr.endsWith('/auto') || rawRefStr === 'auto') && !requestBody.model_id && typeof resolveAutoModel === 'function') {
      const resolved = await resolveAutoModel(provider, route).catch(() => null);
      if (resolved) model = resolved;
    }
    const prompt = String(requestBody.message || requestBody.prompt || '');
    const userTs = new Date().toISOString();
    const turnBody = {
      role: 'user',
      provider,
      message: prompt,
      timestamp: userTs,
      acknowledge_shield_downgrade: Boolean(requestBody.acknowledge_shield_downgrade),
    };
    if (requestBody.comment_reference && typeof requestBody.comment_reference === 'object' && !Array.isArray(requestBody.comment_reference)) {
      turnBody.comment_reference = requestBody.comment_reference;
    }
    if (Array.isArray(requestBody.mentions)) {
      turnBody.mentions = requestBody.mentions;
    }
    if (Array.isArray(requestBody.skills)) {
      turnBody.skills = requestBody.skills;
    }
    if (typeof requestBody.skill === 'string' && requestBody.skill.trim()) {
      turnBody.skill = requestBody.skill.trim();
    }

    // 1. Always pass through WASM first so Privacy Shield 409 guard runs identically to desktop.
    const wasmRes = await coordinator.callHttp({
      method: 'POST',
      path: `/api/documents/${encodeURIComponent(docId)}/chat`,
      headers: {},
      body: turnBody,
    });
    if (wasmRes.status === 409) {
      return new Response(JSON.stringify(wasmRes.body || {}), {
        status: 409,
        headers: { 'Content-Type': 'application/json' },
      });
    }
    if (wasmRes.status >= 400) {
      return new Response(JSON.stringify(wasmRes.body || {}), {
        status: wasmRes.status,
        headers: { 'Content-Type': 'application/json' },
      });
    }

    const apiKey = await getApiKey(provider);
    if (!apiKey) {
      return ndjsonResponse([
        {
          type: 'error',
          code: 'missing_api_key',
          message: `No API key configured for hosted provider "${provider}". Open Settings > API Keys to add one.`,
        },
      ], 200);
    }

    const docRes = await coordinator.callHttp({
      method: 'GET',
      path: `/api/documents/${encodeURIComponent(docId)}`,
      headers: {},
      body: null,
    }).catch(() => null);
    const docData = docRes?.status === 200 ? docRes.body : null;
    const docEtag = docRes?.headers?.ETag || docRes?.headers?.etag || '';
    const systemPrompt = docData ? buildSystemPrompt(docData) : '';

    const history = Array.isArray(wasmRes.body?.turns) ? wasmRes.body.turns.slice(0, -1) : [];
    const targetHtml = typeof requestBody.target === 'string' ? requestBody.target.trim() : '';
    const providerPrompt = targetHtml
      ? `Target passage HTML:\n${targetHtml}\n\nUser instruction:\n${prompt}`
      : prompt;
    const activeRegion = endpointRegion || (typeof getEndpointRegion === 'function' ? await getEndpointRegion(provider).catch(() => null) : null);
    const reqSpec = buildProviderRequest(provider, model, providerPrompt, apiKey, history, systemPrompt, thinking, activeRegion);
    let upstream;
    try {
      upstream = await callWithOptionalRelay({
        ...reqSpec,
        relayOrigin,
        useRelay,
        fetchImpl,
      });
    } catch (err) {
      return ndjsonResponse([
        { type: 'error', code: 'provider_unreachable', message: String(err?.message || err) },
      ], 200);
    }

    if (!upstream.ok) {
      const errText = await upstream.text().catch(() => '');
      return ndjsonResponse([
        {
          type: 'error',
          code: `provider_http_${upstream.status}`,
          message: errText || `Provider returned HTTP ${upstream.status}`,
        },
      ], 200);
    }

    async function finalizeTurn(assembled) {
      const raw = String(assembled || '');
      const docMatch = /<papyrus-document>([\s\S]*?)<\/papyrus-document>/i.exec(raw);
      let changed = false;
      let meta = null;
      let replyText = raw.trim();
      if (docMatch) {
        const nextBody = docMatch[1].trim();
        const withoutTag = raw.replace(docMatch[0], '').trim();
        replyText = withoutTag || 'Updated the document.';
        const updRes = await coordinator.callHttp({
          method: 'PUT',
          path: `/api/documents/${encodeURIComponent(docId)}`,
          headers: docEtag ? { 'If-Match': docEtag } : {},
          body: { body_html: nextBody, modified: new Date().toISOString() },
        }).catch(() => null);
        if (updRes && updRes.status >= 200 && updRes.status < 300) {
          changed = true;
          meta = updRes.body || null;
          if (typeof onDocumentUpdated === 'function' && updRes.body) {
            await onDocumentUpdated(updRes.body).catch(() => {});
          }
        }
      }
      await coordinator.callHttp({
        method: 'POST',
        path: `/api/documents/${encodeURIComponent(docId)}/chat`,
        headers: {},
        body: {
          role: 'assistant',
          provider,
          message: replyText,
          changed,
          timestamp: new Date().toISOString(),
        },
      }).catch(() => null);
      return {
        type: 'done',
        reply: replyText,
        text: replyText,
        changed,
        meta,
        provider,
        model,
      };
    }

    const ct = (upstream.headers.get('content-type') || '').toLowerCase();
    if (!upstream.body || !ct.includes('text/event-stream')) {
      const jsonBody = await upstream.json().catch(() => ({}));
      const fullText = extractDeltaText(provider, jsonBody) || String(jsonBody.output_text || '');
      const doneEvent = await finalizeTurn(fullText);
      return ndjsonResponse([
        ...(fullText ? [{ type: 'delta', text: fullText }] : []),
        doneEvent,
      ], 200);
    }

    const reader = upstream.body.getReader();
    let buffer = '';
    let assembled = '';
    const stream = new ReadableStream({
      async start(controller) {
        try {
          for (;;) {
            const { done, value } = await reader.read();
            if (done) break;
            buffer += decoder.decode(value, { stream: true });
            const lines = buffer.split(/\r?\n/);
            buffer = lines.pop() || '';
            for (const line of lines) {
              if (!line.startsWith('data:')) continue;
              const dataStr = line.slice(5).trim();
              if (!dataStr || dataStr === '[DONE]') continue;
              let parsed;
              try {
                parsed = JSON.parse(dataStr);
              } catch {
                continue;
              }
              const delta = extractDeltaText(provider, parsed);
              if (delta) {
                assembled += delta;
                controller.enqueue(encoder.encode(JSON.stringify({ type: 'delta', text: delta }) + '\n'));
              }
            }
          }
          const doneEvent = await finalizeTurn(assembled);
          controller.enqueue(encoder.encode(JSON.stringify(doneEvent) + '\n'));
          controller.close();
        } catch (err) {
          controller.enqueue(
            encoder.encode(JSON.stringify({ type: 'error', message: String(err?.message || err) }) + '\n'),
          );
          controller.close();
        }
      },
    });

    return new Response(stream, {
      status: 200,
      headers: { 'Content-Type': 'application/x-ndjson', 'Cache-Control': 'no-store' },
    });
  }

  async function completeText({
    modelChoice,
    systemPrompt = '',
    userPrompt = '',
    getApiKey,
    relayOrigin = null,
    useRelay = false,
    endpointRegion = null,
    getEndpointRegion = null,
    fetchImpl = globalThis.fetch.bind(globalThis),
  }) {
    const rawRef = typeof modelChoice === 'string'
      ? modelChoice
      : String(modelChoice?.model || '').trim();
    const { provider, model } = providerForModelRef(rawRef);
    if (!Object.prototype.hasOwnProperty.call(PROVIDER_ENDPOINTS, provider)) {
      throw new Error(`Unsupported provider on Papyrus Web: ${provider}`);
    }
    const thinking = typeof modelChoice === 'object' ? (modelChoice?.thinking || null) : null;
    const apiKey = getApiKey ? await getApiKey(provider) : null;
    if (!apiKey) {
      throw new Error(`Add a ${provider} API key in Settings to run library preparation.`);
    }
    const activeRegion = endpointRegion || (typeof getEndpointRegion === 'function' ? await getEndpointRegion(provider).catch(() => null) : null);
    const reqSpec = buildProviderRequest(provider, model, userPrompt, apiKey, [], systemPrompt, thinking, activeRegion);
    reqSpec.body = { ...reqSpec.body, stream: false };
    const upstream = await callWithOptionalRelay({
      url: reqSpec.url,
      headers: reqSpec.headers,
      body: reqSpec.body,
      relayOrigin,
      useRelay,
      fetchImpl,
    });
    if (!upstream.ok) {
      const errText = await upstream.text().catch(() => '');
      throw new Error(errText || `Provider returned HTTP ${upstream.status}`);
    }
    const ct = (upstream.headers.get('content-type') || '').toLowerCase();
    let text = '';
    if (ct.includes('text/event-stream') && upstream.body) {
      const raw = await upstream.text().catch(() => '');
      for (const line of raw.split(/\r?\n/)) {
        if (!line.startsWith('data:')) continue;
        const payload = line.slice(5).trim();
        if (!payload || payload === '[DONE]') continue;
        try {
          text += extractDeltaText(provider, JSON.parse(payload));
        } catch {}
      }
    } else {
      const jsonBody = await upstream.json().catch(() => ({}));
      text = extractDeltaText(provider, jsonBody)
        || (Array.isArray(jsonBody?.content) ? jsonBody.content.map((c) => c?.text || '').join('') : '')
        || String(jsonBody?.output_text || '');
    }
    const clean = String(text || '').trim();
    if (!clean) {
      throw new Error('Model returned an empty summary.');
    }
    return { provider, model: rawRef || `${provider}/${model}`, text: clean };
  }

  return {
    PROVIDER_ENDPOINTS,
    PROVIDER_REGIONAL_ENDPOINTS,
    resolveProviderEndpoint,
    providerForModelRef,
    buildProviderRequest,
    extractDeltaText,
    streamChatTurn,
    completeText,
  };
});
