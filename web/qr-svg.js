// Pure zero-dependency ISO/IEC 18004 Byte-mode ECC-M QR Code SVG renderer
// for Papyrus Web pairing & Vault handoff QR codes (REQ-PAP-446, DET-PAP-470).
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusQrSvg = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  const encoder = new TextEncoder();

  // ISO/IEC 18004 Version 1..10, Error Correction Level M parameters
  const VERSIONS_M = [
    null,
    { size: 21, total: 26, ec: 10, blocks: [[1, 16]], align: [] },
    { size: 25, total: 44, ec: 16, blocks: [[1, 28]], align: [6, 18] },
    { size: 29, total: 70, ec: 26, blocks: [[1, 44]], align: [6, 22] },
    { size: 33, total: 100, ec: 18, blocks: [[2, 32]], align: [6, 26] },
    { size: 37, total: 134, ec: 24, blocks: [[2, 43]], align: [6, 30] },
    { size: 41, total: 172, ec: 16, blocks: [[4, 27]], align: [6, 34] },
    { size: 45, total: 196, ec: 18, blocks: [[4, 31]], align: [6, 22, 38] },
    { size: 49, total: 242, ec: 22, blocks: [[2, 38], [2, 39]], align: [6, 24, 42] },
    { size: 53, total: 292, ec: 22, blocks: [[3, 36], [2, 37]], align: [6, 26, 46] },
    { size: 57, total: 346, ec: 26, blocks: [[4, 43], [1, 44]], align: [6, 28, 50] },
  ];

  // GF(256) with primitive polynomial 0x11d (285)
  const GF_EXP = new Uint8Array(512);
  const GF_LOG = new Uint8Array(256);
  {
    let x = 1;
    for (let i = 0; i < 255; i += 1) {
      GF_EXP[i] = x;
      GF_LOG[x] = i;
      x <<= 1;
      if (x & 0x100) x ^= 0x11d;
    }
    for (let i = 255; i < 512; i += 1) GF_EXP[i] = GF_EXP[i - 255];
  }

  function gfMul(a, b) {
    if (a === 0 || b === 0) return 0;
    return GF_EXP[GF_LOG[a] + GF_LOG[b]];
  }

  function rsGeneratorPoly(degree) {
    let poly = [1];
    for (let i = 0; i < degree; i += 1) {
      const next = new Array(poly.length + 1).fill(0);
      const factor = GF_EXP[i];
      for (let j = 0; j < poly.length; j += 1) {
        next[j] ^= poly[j];
        next[j + 1] ^= gfMul(poly[j], factor);
      }
      poly = next;
    }
    return poly;
  }

  function rsComputeEc(data, ecCount) {
    const gen = rsGeneratorPoly(ecCount);
    const work = new Uint8Array(data.length + ecCount);
    work.set(data, 0);
    for (let i = 0; i < data.length; i += 1) {
      const coef = work[i];
      if (coef !== 0) {
        for (let j = 0; j < gen.length; j += 1) {
          work[i + j] ^= gfMul(gen[j], coef);
        }
      }
    }
    return work.slice(data.length);
  }

  function pickVersion(byteLen) {
    for (let v = 1; v < VERSIONS_M.length; v += 1) {
      const info = VERSIONS_M[v];
      const totalData = info.blocks.reduce((acc, [count, size]) => acc + count * size, 0);
      const countBits = v <= 9 ? 8 : 16;
      const cap = Math.floor((totalData * 8 - 4 - countBits) / 8);
      if (byteLen <= cap) return { version: v, info, totalData, countBits };
    }
    throw new RangeError(`QR payload too long (${byteLen} bytes > Version 10 ECC-M capacity)`);
  }

  function buildCodewords(bytes, spec) {
    const { totalData, countBits, info } = spec;
    const bitBuf = [];
    const pushBits = (val, len) => {
      for (let i = len - 1; i >= 0; i -= 1) bitBuf.push((val >>> i) & 1);
    };
    pushBits(0b0100, 4); // Byte mode
    pushBits(bytes.length, countBits);
    for (const b of bytes) pushBits(b, 8);
    const remBits = totalData * 8 - bitBuf.length;
    pushBits(0, Math.min(4, remBits));
    while (bitBuf.length % 8 !== 0) bitBuf.push(0);
    const data = new Uint8Array(totalData);
    for (let i = 0; i < bitBuf.length / 8; i += 1) {
      let byte = 0;
      for (let b = 0; b < 8; b += 1) byte = (byte << 1) | bitBuf[i * 8 + b];
      data[i] = byte;
    }
    let padToggle = 0;
    for (let i = bitBuf.length / 8; i < totalData; i += 1) {
      data[i] = padToggle === 0 ? 0xec : 0x11;
      padToggle ^= 1;
    }

    const dataBlocks = [];
    const ecBlocks = [];
    let offset = 0;
    for (const [count, size] of info.blocks) {
      for (let k = 0; k < count; k += 1) {
        const blk = data.slice(offset, offset + size);
        offset += size;
        dataBlocks.push(blk);
        ecBlocks.push(rsComputeEc(blk, info.ec));
      }
    }

    const out = [];
    const maxDataLen = Math.max(...dataBlocks.map((b) => b.length));
    for (let i = 0; i < maxDataLen; i += 1) {
      for (const blk of dataBlocks) if (i < blk.length) out.push(blk[i]);
    }
    for (let i = 0; i < info.ec; i += 1) {
      for (const blk of ecBlocks) out.push(blk[i]);
    }
    return new Uint8Array(out);
  }

  function bchFormatBits(mask) {
    // ECC M = 0b00
    const data = mask & 0x7;
    let d = data << 10;
    for (let i = 4; i >= 0; i -= 1) {
      if ((d >>> (i + 10)) & 1) d ^= 0x537 << i;
    }
    return ((data << 10) | d) ^ 0x5412;
  }

  function golayVersionBits(version) {
    let d = version << 12;
    for (let i = 5; i >= 0; i -= 1) {
      if ((d >>> (i + 12)) & 1) d ^= 0x1f25 << i;
    }
    return (version << 12) | d;
  }

  function buildFunctionMatrix(version, info) {
    const n = info.size;
    const mod = Array.from({ length: n }, () => new Uint8Array(n)); // 0=unset, 1=light, 2=dark
    const isFunc = Array.from({ length: n }, () => new Uint8Array(n));

    const setFunc = (r, c, dark) => {
      if (r < 0 || c < 0 || r >= n || c >= n) return;
      mod[r][c] = dark ? 2 : 1;
      isFunc[r][c] = 1;
    };

    const drawFinder = (top, left) => {
      for (let r = -1; r <= 7; r += 1) {
        for (let c = -1; c <= 7; c += 1) {
          const dark = r >= 0 && r <= 6 && c >= 0 && c <= 6 &&
            (r === 0 || r === 6 || c === 0 || c === 6 || (r >= 2 && r <= 4 && c >= 2 && c <= 4));
          setFunc(top + r, left + c, dark);
        }
      }
    };
    drawFinder(0, 0);
    drawFinder(0, n - 7);
    drawFinder(n - 7, 0);

    // Timing patterns
    for (let i = 8; i < n - 8; i += 1) {
      setFunc(6, i, i % 2 === 0);
      setFunc(i, 6, i % 2 === 0);
    }

    // Alignment patterns
    const pos = info.align;
    for (let i = 0; i < pos.length; i += 1) {
      for (let j = 0; j < pos.length; j += 1) {
        if ((i === 0 && j === 0) || (i === 0 && j === pos.length - 1) || (i === pos.length - 1 && j === 0)) continue;
        const cr = pos[i];
        const cc = pos[j];
        for (let dr = -2; dr <= 2; dr += 1) {
          for (let dc = -2; dc <= 2; dc += 1) {
            const dark = Math.max(Math.abs(dr), Math.abs(dc)) === 2 || (dr === 0 && dc === 0);
            setFunc(cr + dr, cc + dc, dark);
          }
        }
      }
    }

    // Reserve format areas + dark module
    for (let i = 0; i <= 8; i += 1) {
      if (i !== 6) {
        setFunc(8, i, false);
        setFunc(i, 8, false);
      }
    }
    for (let i = 0; i < 8; i += 1) setFunc(8, n - 1 - i, false);
    for (let i = 0; i < 7; i += 1) setFunc(n - 1 - i, 8, false);
    setFunc(n - 8, 8, true);

    // Reserve + draw version info for V >= 7
    if (version >= 7) {
      const vBits = golayVersionBits(version);
      for (let i = 0; i < 18; i += 1) {
        const bit = Boolean((vBits >>> i) & 1);
        const a = Math.floor(i / 3);
        const b = n - 11 + (i % 3);
        setFunc(a, b, bit);
        setFunc(b, a, bit);
      }
    }

    return { n, mod, isFunc };
  }

  function applyDataAndMask(base, codewords, mask) {
    const { n, mod: baseMod, isFunc } = base;
    const grid = baseMod.map((row) => Uint8Array.from(row));

    const maskPred = (r, c) => {
      switch (mask) {
        case 0: return (r + c) % 2 === 0;
        case 1: return r % 2 === 0;
        case 2: return c % 3 === 0;
        case 3: return (r + c) % 3 === 0;
        case 4: return (Math.floor(r / 2) + Math.floor(c / 3)) % 2 === 0;
        case 5: return ((r * c) % 2) + ((r * c) % 3) === 0;
        case 6: return (((r * c) % 2) + ((r * c) % 3)) % 2 === 0;
        case 7: return (((r + c) % 2) + ((r * c) % 3)) % 2 === 0;
        default: return false;
      }
    };

    let bitIdx = 0;
    const totalBits = codewords.length * 8;
    let up = true;
    for (let right = n - 1; right >= 1; right -= 2) {
      if (right === 6) right = 5;
      for (let step = 0; step < n; step += 1) {
        const r = up ? n - 1 - step : step;
        for (let k = 0; k < 2; k += 1) {
          const c = right - k;
          if (isFunc[r][c]) continue;
          let bit = false;
          if (bitIdx < totalBits) {
            bit = Boolean((codewords[bitIdx >>> 3] >>> (7 - (bitIdx & 7))) & 1);
            bitIdx += 1;
          }
          if (maskPred(r, c)) bit = !bit;
          grid[r][c] = bit ? 2 : 1;
        }
      }
      up = !up;
    }

    const fmt = bchFormatBits(mask);
    for (let i = 0; i < 6; i += 1) grid[8][i] = ((fmt >>> i) & 1) ? 2 : 1;
    grid[8][7] = ((fmt >>> 6) & 1) ? 2 : 1;
    grid[8][8] = ((fmt >>> 7) & 1) ? 2 : 1;
    grid[7][8] = ((fmt >>> 8) & 1) ? 2 : 1;
    for (let i = 9; i < 15; i += 1) grid[14 - i][8] = ((fmt >>> i) & 1) ? 2 : 1;
    for (let i = 0; i < 8; i += 1) grid[8][n - 1 - i] = ((fmt >>> (14 - i)) & 1) ? 2 : 1;
    for (let i = 0; i < 7; i += 1) grid[n - 1 - i][8] = ((fmt >>> i) & 1) ? 2 : 1;

    return grid.map((row) => Array.from(row, (cell) => cell === 2));
  }

  function scoreMatrix(matrix) {
    const n = matrix.length;
    let penalty = 0;
    // Rule 1: adjacent same-color modules
    for (let r = 0; r < n; r += 1) {
      let runLen = 1;
      let prev = matrix[r][0];
      for (let c = 1; c < n; c += 1) {
        if (matrix[r][c] === prev) {
          runLen += 1;
          if (runLen === 5) penalty += 3;
          else if (runLen > 5) penalty += 1;
        } else {
          prev = matrix[r][c];
          runLen = 1;
        }
      }
    }
    for (let c = 0; c < n; c += 1) {
      let runLen = 1;
      let prev = matrix[0][c];
      for (let r = 1; r < n; r += 1) {
        if (matrix[r][c] === prev) {
          runLen += 1;
          if (runLen === 5) penalty += 3;
          else if (runLen > 5) penalty += 1;
        } else {
          prev = matrix[r][c];
          runLen = 1;
        }
      }
    }
    // Rule 2: 2x2 blocks
    for (let r = 0; r < n - 1; r += 1) {
      for (let c = 0; c < n - 1; c += 1) {
        const v = matrix[r][c];
        if (v === matrix[r][c + 1] && v === matrix[r + 1][c] && v === matrix[r + 1][c + 1]) penalty += 3;
      }
    }
    // Rule 4: dark ratio deviation from 50%
    let dark = 0;
    for (let r = 0; r < n; r += 1) for (let c = 0; c < n; c += 1) if (matrix[r][c]) dark += 1;
    const pct = (dark * 100) / (n * n);
    const prevFive = Math.abs(Math.floor(pct / 5) * 5 - 50) / 5;
    const nextFive = Math.abs(Math.ceil(pct / 5) * 5 - 50) / 5;
    penalty += Math.min(prevFive, nextFive) * 10;
    return penalty;
  }

  function encodeQrMatrix(text) {
    const bytes = encoder.encode(String(text || ''));
    const spec = pickVersion(bytes.length);
    const codewords = buildCodewords(bytes, spec);
    const base = buildFunctionMatrix(spec.version, spec.info);
    let bestMatrix = null;
    let bestScore = Infinity;
    for (let mask = 0; mask < 8; mask += 1) {
      const candidate = applyDataAndMask(base, codewords, mask);
      const s = scoreMatrix(candidate);
      if (s < bestScore) {
        bestScore = s;
        bestMatrix = candidate;
      }
    }
    return bestMatrix;
  }

  function renderQrSvg(text, { size = 200, margin = 4, dark = '#111827', light = '#ffffff' } = {}) {
    const matrix = encodeQrMatrix(text);
    const n = matrix.length;
    const dim = n + margin * 2;
    let path = '';
    for (let r = 0; r < n; r += 1) {
      for (let c = 0; c < n; c += 1) {
        if (matrix[r][c]) path += `M${c + margin},${r + margin}h1v1h-1z`;
      }
    }
    return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${dim} ${dim}" width="${size}" height="${size}" shape-rendering="crispEdges"><rect width="100%" height="100%" fill="${light}"/><path d="${path}" fill="${dark}"/></svg>`;
  }

  function renderQrDataUri(text, options = {}) {
    return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(renderQrSvg(text, options))}`;
  }

  return {
    encodeQrMatrix,
    renderQrSvg,
    renderQrDataUri,
  };
});
