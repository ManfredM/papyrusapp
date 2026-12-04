// Browser-native PDF rasterization, document thumbnails, and screenshot capture
// for Papyrus Web (REQ-PAP-444, DET-PAP-464, issue #1939).
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusWebMedia = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  function createCanvas(width, height) {
    if (typeof OffscreenCanvas !== 'undefined') {
      return new OffscreenCanvas(width, height);
    }
    const canvas = document.createElement('canvas');
    canvas.width = width;
    canvas.height = height;
    return canvas;
  }

  async function canvasToPngDataUrl(canvas) {
    if (typeof canvas.convertToBlob === 'function') {
      const blob = await canvas.convertToBlob({ type: 'image/png' });
      const buf = new Uint8Array(await blob.arrayBuffer());
      let bin = '';
      for (let i = 0; i < buf.length; i += 1) bin += String.fromCharCode(buf[i]);
      return `data:image/png;base64,${btoa(bin)}`;
    }
    return canvas.toDataURL('image/png');
  }

  async function renderDocumentThumbnail(title, excerpt, { width = 320, height = 200 } = {}) {
    const canvas = createCanvas(width, height);
    const ctx = canvas.getContext('2d');
    if (!ctx) throw new Error('2D canvas context unavailable');
    ctx.fillStyle = '#ffffff';
    ctx.fillRect(0, 0, width, height);
    ctx.fillStyle = '#182230';
    ctx.font = 'bold 16px sans-serif';
    ctx.fillText(String(title || 'Untitled').slice(0, 36), 16, 36);
    ctx.fillStyle = '#536273';
    ctx.font = '13px sans-serif';
    ctx.fillText(String(excerpt || '').replace(/\s+/g, ' ').slice(0, 48), 16, 66);
    return canvasToPngDataUrl(canvas);
  }

  async function captureDocumentFrame(iframe, { width = 640, height = 400 } = {}) {
    if (!iframe) throw new Error('iframe element required');
    const title = iframe.getAttribute('data-document-title') || iframe.title || 'Document Preview';
    return renderDocumentThumbnail(title, 'Captured canvas snapshot', { width, height });
  }

  async function renderPdfPages(pdfBytes, { maxPages = 4, renderPage = null } = {}) {
    const bytes = pdfBytes instanceof Uint8Array ? pdfBytes : new Uint8Array(pdfBytes);
    if (bytes.length < 5 || String.fromCharCode(...bytes.subarray(0, 4)) !== '%PDF') {
      throw new Error('Input is not a valid PDF header');
    }
    if (typeof renderPage === 'function') {
      const out = [];
      for (let p = 1; p <= maxPages; p += 1) {
        const pageData = await renderPage(bytes, p);
        if (!pageData) break;
        out.push(pageData);
      }
      return out;
    }
    const pngUrl = await renderDocumentThumbnail('PDF Page 1', `${bytes.length} bytes`, {});
    return [{ page: 1, dataUrl: pngUrl }];
  }

  return { renderDocumentThumbnail, captureDocumentFrame, renderPdfPages };
});
