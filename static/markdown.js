// GENERATED from design-system/markdown.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
// Papyrus — Markdown renderer for assistant chat messages (LLMs answer in
// Markdown). Served at /markdown.js, embedded in the binary via include_str!,
// and loaded before app.js.
//
// SECURITY BOUNDARY. Assistant text is placed into the *non-sandboxed* app
// frame, and the model can be steered by untrusted input (document content,
// web-search results). This renderer therefore builds output ONLY from
// createElement + createTextNode / textContent — model text never reaches an
// HTML-parsing sink (no innerHTML/insertAdjacentHTML), so it can never inject
// live HTML or script. Element tags come from a fixed set and link hrefs are
// restricted to http(s)/mailto. tests/markdown.test.mjs pins these invariants.
//
// The `doc` argument is the DOM factory (the real `document` in the browser; a
// tiny shim in the test) — passing it in keeps this file pure and importable.
//
// Supported subset (what LLMs actually emit): headings, nested bullet/numbered
// lists, fenced + inline code, blockquotes, horizontal rules, GFM pipe tables,
// links, bold, italic, strikethrough, numeric and a closed named-entity set,
// fixed break/small tags, a bounded inline-TeX subset, and reconstructed
// semantic HTML with message-scoped CSS (REQ-PAP-312 / DET-PAP-307). Anything
// else falls through as plain text.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusMarkdown = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  const MD_INLINE = [
    { re: /(?<!\\)`([^`]+)`/, tag: 'code', raw: true }, // code span — inner not parsed
    { re: /(?<!\\)\*\*([^*]+?)\*\*/, tag: 'strong' },
    { re: /(?<!\\)\*([^*\n]+?)\*/, tag: 'em' },
    { re: /(?<!\\)~~([^~]+?)~~/, tag: 'del' },
    { re: /(?<!\\)\[([^\]]+)\]\(([^)\s]+)\)/, tag: 'a' },
    { re: /\\?<small>(.*?)\\?<\/small>/i, tag: 'small' },
    { re: /\\?<br\s*\/?>/i, tag: 'br', empty: true },
    { re: /(?<!\\)\$([^$`\n]+)\$/, tag: 'math' },
  ];

  // Issue #898 / DET-PAP-307: every standard HTML5 named character reference
  // (WHATWG list, the semicolon forms), generated from Python's
  // html.entities.html5. Names are case-sensitive, as in HTML.
  const NAMED_ENTITIES = (() => {
    const table = Object.create(null);
    for (const pair of "AElig=\u00c6\u0001AMP=&\u0001Aacute=\u00c1\u0001Abreve=\u0102\u0001Acirc=\u00c2\u0001Acy=\u0410\u0001Afr=\ud835\udd04\u0001Agrave=\u00c0\u0001Alpha=\u0391\u0001Amacr=\u0100\u0001And=\u2a53\u0001Aogon=\u0104\u0001Aopf=\ud835\udd38\u0001ApplyFunction=\u2061\u0001Aring=\u00c5\u0001Ascr=\ud835\udc9c\u0001Assign=\u2254\u0001Atilde=\u00c3\u0001Auml=\u00c4\u0001Backslash=\u2216\u0001Barv=\u2ae7\u0001Barwed=\u2306\u0001Bcy=\u0411\u0001Because=\u2235\u0001Bernoullis=\u212c\u0001Beta=\u0392\u0001Bfr=\ud835\udd05\u0001Bopf=\ud835\udd39\u0001Breve=\u02d8\u0001Bscr=\u212c\u0001Bumpeq=\u224e\u0001CHcy=\u0427\u0001COPY=\u00a9\u0001Cacute=\u0106\u0001Cap=\u22d2\u0001CapitalDifferentialD=\u2145\u0001Cayleys=\u212d\u0001Ccaron=\u010c\u0001Ccedil=\u00c7\u0001Ccirc=\u0108\u0001Cconint=\u2230\u0001Cdot=\u010a\u0001Cedilla=\u00b8\u0001CenterDot=\u00b7\u0001Cfr=\u212d\u0001Chi=\u03a7\u0001CircleDot=\u2299\u0001CircleMinus=\u2296\u0001CirclePlus=\u2295\u0001CircleTimes=\u2297\u0001ClockwiseContourIntegral=\u2232\u0001CloseCurlyDoubleQuote=\u201d\u0001CloseCurlyQuote=\u2019\u0001Colon=\u2237\u0001Colone=\u2a74\u0001Congruent=\u2261\u0001Conint=\u222f\u0001ContourIntegral=\u222e\u0001Copf=\u2102\u0001Coproduct=\u2210\u0001CounterClockwiseContourIntegral=\u2233\u0001Cross=\u2a2f\u0001Cscr=\ud835\udc9e\u0001Cup=\u22d3\u0001CupCap=\u224d\u0001DD=\u2145\u0001DDotrahd=\u2911\u0001DJcy=\u0402\u0001DScy=\u0405\u0001DZcy=\u040f\u0001Dagger=\u2021\u0001Darr=\u21a1\u0001Dashv=\u2ae4\u0001Dcaron=\u010e\u0001Dcy=\u0414\u0001Del=\u2207\u0001Delta=\u0394\u0001Dfr=\ud835\udd07\u0001DiacriticalAcute=\u00b4\u0001DiacriticalDot=\u02d9\u0001DiacriticalDoubleAcute=\u02dd\u0001DiacriticalGrave=`\u0001DiacriticalTilde=\u02dc\u0001Diamond=\u22c4\u0001DifferentialD=\u2146\u0001Dopf=\ud835\udd3b\u0001Dot=\u00a8\u0001DotDot=\u20dc\u0001DotEqual=\u2250\u0001DoubleContourIntegral=\u222f\u0001DoubleDot=\u00a8\u0001DoubleDownArrow=\u21d3\u0001DoubleLeftArrow=\u21d0\u0001DoubleLeftRightArrow=\u21d4\u0001DoubleLeftTee=\u2ae4\u0001DoubleLongLeftArrow=\u27f8\u0001DoubleLongLeftRightArrow=\u27fa\u0001DoubleLongRightArrow=\u27f9\u0001DoubleRightArrow=\u21d2\u0001DoubleRightTee=\u22a8\u0001DoubleUpArrow=\u21d1\u0001DoubleUpDownArrow=\u21d5\u0001DoubleVerticalBar=\u2225\u0001DownArrow=\u2193\u0001DownArrowBar=\u2913\u0001DownArrowUpArrow=\u21f5\u0001DownBreve=\u0311\u0001DownLeftRightVector=\u2950\u0001DownLeftTeeVector=\u295e\u0001DownLeftVector=\u21bd\u0001DownLeftVectorBar=\u2956\u0001DownRightTeeVector=\u295f\u0001DownRightVector=\u21c1\u0001DownRightVectorBar=\u2957\u0001DownTee=\u22a4\u0001DownTeeArrow=\u21a7\u0001Downarrow=\u21d3\u0001Dscr=\ud835\udc9f\u0001Dstrok=\u0110\u0001ENG=\u014a\u0001ETH=\u00d0\u0001Eacute=\u00c9\u0001Ecaron=\u011a\u0001Ecirc=\u00ca\u0001Ecy=\u042d\u0001Edot=\u0116\u0001Efr=\ud835\udd08\u0001Egrave=\u00c8\u0001Element=\u2208\u0001Emacr=\u0112\u0001EmptySmallSquare=\u25fb\u0001EmptyVerySmallSquare=\u25ab\u0001Eogon=\u0118\u0001Eopf=\ud835\udd3c\u0001Epsilon=\u0395\u0001Equal=\u2a75\u0001EqualTilde=\u2242\u0001Equilibrium=\u21cc\u0001Escr=\u2130\u0001Esim=\u2a73\u0001Eta=\u0397\u0001Euml=\u00cb\u0001Exists=\u2203\u0001ExponentialE=\u2147\u0001Fcy=\u0424\u0001Ffr=\ud835\udd09\u0001FilledSmallSquare=\u25fc\u0001FilledVerySmallSquare=\u25aa\u0001Fopf=\ud835\udd3d\u0001ForAll=\u2200\u0001Fouriertrf=\u2131\u0001Fscr=\u2131\u0001GJcy=\u0403\u0001GT=>\u0001Gamma=\u0393\u0001Gammad=\u03dc\u0001Gbreve=\u011e\u0001Gcedil=\u0122\u0001Gcirc=\u011c\u0001Gcy=\u0413\u0001Gdot=\u0120\u0001Gfr=\ud835\udd0a\u0001Gg=\u22d9\u0001Gopf=\ud835\udd3e\u0001GreaterEqual=\u2265\u0001GreaterEqualLess=\u22db\u0001GreaterFullEqual=\u2267\u0001GreaterGreater=\u2aa2\u0001GreaterLess=\u2277\u0001GreaterSlantEqual=\u2a7e\u0001GreaterTilde=\u2273\u0001Gscr=\ud835\udca2\u0001Gt=\u226b\u0001HARDcy=\u042a\u0001Hacek=\u02c7\u0001Hat=^\u0001Hcirc=\u0124\u0001Hfr=\u210c\u0001HilbertSpace=\u210b\u0001Hopf=\u210d\u0001HorizontalLine=\u2500\u0001Hscr=\u210b\u0001Hstrok=\u0126\u0001HumpDownHump=\u224e\u0001HumpEqual=\u224f\u0001IEcy=\u0415\u0001IJlig=\u0132\u0001IOcy=\u0401\u0001Iacute=\u00cd\u0001Icirc=\u00ce\u0001Icy=\u0418\u0001Idot=\u0130\u0001Ifr=\u2111\u0001Igrave=\u00cc\u0001Im=\u2111\u0001Imacr=\u012a\u0001ImaginaryI=\u2148\u0001Implies=\u21d2\u0001Int=\u222c\u0001Integral=\u222b\u0001Intersection=\u22c2\u0001InvisibleComma=\u2063\u0001InvisibleTimes=\u2062\u0001Iogon=\u012e\u0001Iopf=\ud835\udd40\u0001Iota=\u0399\u0001Iscr=\u2110\u0001Itilde=\u0128\u0001Iukcy=\u0406\u0001Iuml=\u00cf\u0001Jcirc=\u0134\u0001Jcy=\u0419\u0001Jfr=\ud835\udd0d\u0001Jopf=\ud835\udd41\u0001Jscr=\ud835\udca5\u0001Jsercy=\u0408\u0001Jukcy=\u0404\u0001KHcy=\u0425\u0001KJcy=\u040c\u0001Kappa=\u039a\u0001Kcedil=\u0136\u0001Kcy=\u041a\u0001Kfr=\ud835\udd0e\u0001Kopf=\ud835\udd42\u0001Kscr=\ud835\udca6\u0001LJcy=\u0409\u0001LT=<\u0001Lacute=\u0139\u0001Lambda=\u039b\u0001Lang=\u27ea\u0001Laplacetrf=\u2112\u0001Larr=\u219e\u0001Lcaron=\u013d\u0001Lcedil=\u013b\u0001Lcy=\u041b\u0001LeftAngleBracket=\u27e8\u0001LeftArrow=\u2190\u0001LeftArrowBar=\u21e4\u0001LeftArrowRightArrow=\u21c6\u0001LeftCeiling=\u2308\u0001LeftDoubleBracket=\u27e6\u0001LeftDownTeeVector=\u2961\u0001LeftDownVector=\u21c3\u0001LeftDownVectorBar=\u2959\u0001LeftFloor=\u230a\u0001LeftRightArrow=\u2194\u0001LeftRightVector=\u294e\u0001LeftTee=\u22a3\u0001LeftTeeArrow=\u21a4\u0001LeftTeeVector=\u295a\u0001LeftTriangle=\u22b2\u0001LeftTriangleBar=\u29cf\u0001LeftTriangleEqual=\u22b4\u0001LeftUpDownVector=\u2951\u0001LeftUpTeeVector=\u2960\u0001LeftUpVector=\u21bf\u0001LeftUpVectorBar=\u2958\u0001LeftVector=\u21bc\u0001LeftVectorBar=\u2952\u0001Leftarrow=\u21d0\u0001Leftrightarrow=\u21d4\u0001LessEqualGreater=\u22da\u0001LessFullEqual=\u2266\u0001LessGreater=\u2276\u0001LessLess=\u2aa1\u0001LessSlantEqual=\u2a7d\u0001LessTilde=\u2272\u0001Lfr=\ud835\udd0f\u0001Ll=\u22d8\u0001Lleftarrow=\u21da\u0001Lmidot=\u013f\u0001LongLeftArrow=\u27f5\u0001LongLeftRightArrow=\u27f7\u0001LongRightArrow=\u27f6\u0001Longleftarrow=\u27f8\u0001Longleftrightarrow=\u27fa\u0001Longrightarrow=\u27f9\u0001Lopf=\ud835\udd43\u0001LowerLeftArrow=\u2199\u0001LowerRightArrow=\u2198\u0001Lscr=\u2112\u0001Lsh=\u21b0\u0001Lstrok=\u0141\u0001Lt=\u226a\u0001Map=\u2905\u0001Mcy=\u041c\u0001MediumSpace=\u205f\u0001Mellintrf=\u2133\u0001Mfr=\ud835\udd10\u0001MinusPlus=\u2213\u0001Mopf=\ud835\udd44\u0001Mscr=\u2133\u0001Mu=\u039c\u0001NJcy=\u040a\u0001Nacute=\u0143\u0001Ncaron=\u0147\u0001Ncedil=\u0145\u0001Ncy=\u041d\u0001NegativeMediumSpace=\u200b\u0001NegativeThickSpace=\u200b\u0001NegativeThinSpace=\u200b\u0001NegativeVeryThinSpace=\u200b\u0001NestedGreaterGreater=\u226b\u0001NestedLessLess=\u226a\u0001NewLine=\n\u0001Nfr=\ud835\udd11\u0001NoBreak=\u2060\u0001NonBreakingSpace=\u00a0\u0001Nopf=\u2115\u0001Not=\u2aec\u0001NotCongruent=\u2262\u0001NotCupCap=\u226d\u0001NotDoubleVerticalBar=\u2226\u0001NotElement=\u2209\u0001NotEqual=\u2260\u0001NotEqualTilde=\u2242\u0338\u0001NotExists=\u2204\u0001NotGreater=\u226f\u0001NotGreaterEqual=\u2271\u0001NotGreaterFullEqual=\u2267\u0338\u0001NotGreaterGreater=\u226b\u0338\u0001NotGreaterLess=\u2279\u0001NotGreaterSlantEqual=\u2a7e\u0338\u0001NotGreaterTilde=\u2275\u0001NotHumpDownHump=\u224e\u0338\u0001NotHumpEqual=\u224f\u0338\u0001NotLeftTriangle=\u22ea\u0001NotLeftTriangleBar=\u29cf\u0338\u0001NotLeftTriangleEqual=\u22ec\u0001NotLess=\u226e\u0001NotLessEqual=\u2270\u0001NotLessGreater=\u2278\u0001NotLessLess=\u226a\u0338\u0001NotLessSlantEqual=\u2a7d\u0338\u0001NotLessTilde=\u2274\u0001NotNestedGreaterGreater=\u2aa2\u0338\u0001NotNestedLessLess=\u2aa1\u0338\u0001NotPrecedes=\u2280\u0001NotPrecedesEqual=\u2aaf\u0338\u0001NotPrecedesSlantEqual=\u22e0\u0001NotReverseElement=\u220c\u0001NotRightTriangle=\u22eb\u0001NotRightTriangleBar=\u29d0\u0338\u0001NotRightTriangleEqual=\u22ed\u0001NotSquareSubset=\u228f\u0338\u0001NotSquareSubsetEqual=\u22e2\u0001NotSquareSuperset=\u2290\u0338\u0001NotSquareSupersetEqual=\u22e3\u0001NotSubset=\u2282\u20d2\u0001NotSubsetEqual=\u2288\u0001NotSucceeds=\u2281\u0001NotSucceedsEqual=\u2ab0\u0338\u0001NotSucceedsSlantEqual=\u22e1\u0001NotSucceedsTilde=\u227f\u0338\u0001NotSuperset=\u2283\u20d2\u0001NotSupersetEqual=\u2289\u0001NotTilde=\u2241\u0001NotTildeEqual=\u2244\u0001NotTildeFullEqual=\u2247\u0001NotTildeTilde=\u2249\u0001NotVerticalBar=\u2224\u0001Nscr=\ud835\udca9\u0001Ntilde=\u00d1\u0001Nu=\u039d\u0001OElig=\u0152\u0001Oacute=\u00d3\u0001Ocirc=\u00d4\u0001Ocy=\u041e\u0001Odblac=\u0150\u0001Ofr=\ud835\udd12\u0001Ograve=\u00d2\u0001Omacr=\u014c\u0001Omega=\u03a9\u0001Omicron=\u039f\u0001Oopf=\ud835\udd46\u0001OpenCurlyDoubleQuote=\u201c\u0001OpenCurlyQuote=\u2018\u0001Or=\u2a54\u0001Oscr=\ud835\udcaa\u0001Oslash=\u00d8\u0001Otilde=\u00d5\u0001Otimes=\u2a37\u0001Ouml=\u00d6\u0001OverBar=\u203e\u0001OverBrace=\u23de\u0001OverBracket=\u23b4\u0001OverParenthesis=\u23dc\u0001PartialD=\u2202\u0001Pcy=\u041f\u0001Pfr=\ud835\udd13\u0001Phi=\u03a6\u0001Pi=\u03a0\u0001PlusMinus=\u00b1\u0001Poincareplane=\u210c\u0001Popf=\u2119\u0001Pr=\u2abb\u0001Precedes=\u227a\u0001PrecedesEqual=\u2aaf\u0001PrecedesSlantEqual=\u227c\u0001PrecedesTilde=\u227e\u0001Prime=\u2033\u0001Product=\u220f\u0001Proportion=\u2237\u0001Proportional=\u221d\u0001Pscr=\ud835\udcab\u0001Psi=\u03a8\u0001QUOT=\"\u0001Qfr=\ud835\udd14\u0001Qopf=\u211a\u0001Qscr=\ud835\udcac\u0001RBarr=\u2910\u0001REG=\u00ae\u0001Racute=\u0154\u0001Rang=\u27eb\u0001Rarr=\u21a0\u0001Rarrtl=\u2916\u0001Rcaron=\u0158\u0001Rcedil=\u0156\u0001Rcy=\u0420\u0001Re=\u211c\u0001ReverseElement=\u220b\u0001ReverseEquilibrium=\u21cb\u0001ReverseUpEquilibrium=\u296f\u0001Rfr=\u211c\u0001Rho=\u03a1\u0001RightAngleBracket=\u27e9\u0001RightArrow=\u2192\u0001RightArrowBar=\u21e5\u0001RightArrowLeftArrow=\u21c4\u0001RightCeiling=\u2309\u0001RightDoubleBracket=\u27e7\u0001RightDownTeeVector=\u295d\u0001RightDownVector=\u21c2\u0001RightDownVectorBar=\u2955\u0001RightFloor=\u230b\u0001RightTee=\u22a2\u0001RightTeeArrow=\u21a6\u0001RightTeeVector=\u295b\u0001RightTriangle=\u22b3\u0001RightTriangleBar=\u29d0\u0001RightTriangleEqual=\u22b5\u0001RightUpDownVector=\u294f\u0001RightUpTeeVector=\u295c\u0001RightUpVector=\u21be\u0001RightUpVectorBar=\u2954\u0001RightVector=\u21c0\u0001RightVectorBar=\u2953\u0001Rightarrow=\u21d2\u0001Ropf=\u211d\u0001RoundImplies=\u2970\u0001Rrightarrow=\u21db\u0001Rscr=\u211b\u0001Rsh=\u21b1\u0001RuleDelayed=\u29f4\u0001SHCHcy=\u0429\u0001SHcy=\u0428\u0001SOFTcy=\u042c\u0001Sacute=\u015a\u0001Sc=\u2abc\u0001Scaron=\u0160\u0001Scedil=\u015e\u0001Scirc=\u015c\u0001Scy=\u0421\u0001Sfr=\ud835\udd16\u0001ShortDownArrow=\u2193\u0001ShortLeftArrow=\u2190\u0001ShortRightArrow=\u2192\u0001ShortUpArrow=\u2191\u0001Sigma=\u03a3\u0001SmallCircle=\u2218\u0001Sopf=\ud835\udd4a\u0001Sqrt=\u221a\u0001Square=\u25a1\u0001SquareIntersection=\u2293\u0001SquareSubset=\u228f\u0001SquareSubsetEqual=\u2291\u0001SquareSuperset=\u2290\u0001SquareSupersetEqual=\u2292\u0001SquareUnion=\u2294\u0001Sscr=\ud835\udcae\u0001Star=\u22c6\u0001Sub=\u22d0\u0001Subset=\u22d0\u0001SubsetEqual=\u2286\u0001Succeeds=\u227b\u0001SucceedsEqual=\u2ab0\u0001SucceedsSlantEqual=\u227d\u0001SucceedsTilde=\u227f\u0001SuchThat=\u220b\u0001Sum=\u2211\u0001Sup=\u22d1\u0001Superset=\u2283\u0001SupersetEqual=\u2287\u0001Supset=\u22d1\u0001THORN=\u00de\u0001TRADE=\u2122\u0001TSHcy=\u040b\u0001TScy=\u0426\u0001Tab=\t\u0001Tau=\u03a4\u0001Tcaron=\u0164\u0001Tcedil=\u0162\u0001Tcy=\u0422\u0001Tfr=\ud835\udd17\u0001Therefore=\u2234\u0001Theta=\u0398\u0001ThickSpace=\u205f\u200a\u0001ThinSpace=\u2009\u0001Tilde=\u223c\u0001TildeEqual=\u2243\u0001TildeFullEqual=\u2245\u0001TildeTilde=\u2248\u0001Topf=\ud835\udd4b\u0001TripleDot=\u20db\u0001Tscr=\ud835\udcaf\u0001Tstrok=\u0166\u0001Uacute=\u00da\u0001Uarr=\u219f\u0001Uarrocir=\u2949\u0001Ubrcy=\u040e\u0001Ubreve=\u016c\u0001Ucirc=\u00db\u0001Ucy=\u0423\u0001Udblac=\u0170\u0001Ufr=\ud835\udd18\u0001Ugrave=\u00d9\u0001Umacr=\u016a\u0001UnderBar=_\u0001UnderBrace=\u23df\u0001UnderBracket=\u23b5\u0001UnderParenthesis=\u23dd\u0001Union=\u22c3\u0001UnionPlus=\u228e\u0001Uogon=\u0172\u0001Uopf=\ud835\udd4c\u0001UpArrow=\u2191\u0001UpArrowBar=\u2912\u0001UpArrowDownArrow=\u21c5\u0001UpDownArrow=\u2195\u0001UpEquilibrium=\u296e\u0001UpTee=\u22a5\u0001UpTeeArrow=\u21a5\u0001Uparrow=\u21d1\u0001Updownarrow=\u21d5\u0001UpperLeftArrow=\u2196\u0001UpperRightArrow=\u2197\u0001Upsi=\u03d2\u0001Upsilon=\u03a5\u0001Uring=\u016e\u0001Uscr=\ud835\udcb0\u0001Utilde=\u0168\u0001Uuml=\u00dc\u0001VDash=\u22ab\u0001Vbar=\u2aeb\u0001Vcy=\u0412\u0001Vdash=\u22a9\u0001Vdashl=\u2ae6\u0001Vee=\u22c1\u0001Verbar=\u2016\u0001Vert=\u2016\u0001VerticalBar=\u2223\u0001VerticalLine=|\u0001VerticalSeparator=\u2758\u0001VerticalTilde=\u2240\u0001VeryThinSpace=\u200a\u0001Vfr=\ud835\udd19\u0001Vopf=\ud835\udd4d\u0001Vscr=\ud835\udcb1\u0001Vvdash=\u22aa\u0001Wcirc=\u0174\u0001Wedge=\u22c0\u0001Wfr=\ud835\udd1a\u0001Wopf=\ud835\udd4e\u0001Wscr=\ud835\udcb2\u0001Xfr=\ud835\udd1b\u0001Xi=\u039e\u0001Xopf=\ud835\udd4f\u0001Xscr=\ud835\udcb3\u0001YAcy=\u042f\u0001YIcy=\u0407\u0001YUcy=\u042e\u0001Yacute=\u00dd\u0001Ycirc=\u0176\u0001Ycy=\u042b\u0001Yfr=\ud835\udd1c\u0001Yopf=\ud835\udd50\u0001Yscr=\ud835\udcb4\u0001Yuml=\u0178\u0001ZHcy=\u0416\u0001Zacute=\u0179\u0001Zcaron=\u017d\u0001Zcy=\u0417\u0001Zdot=\u017b\u0001ZeroWidthSpace=\u200b\u0001Zeta=\u0396\u0001Zfr=\u2128\u0001Zopf=\u2124\u0001Zscr=\ud835\udcb5\u0001aacute=\u00e1\u0001abreve=\u0103\u0001ac=\u223e\u0001acE=\u223e\u0333\u0001acd=\u223f\u0001acirc=\u00e2\u0001acute=\u00b4\u0001acy=\u0430\u0001aelig=\u00e6\u0001af=\u2061\u0001afr=\ud835\udd1e\u0001agrave=\u00e0\u0001alefsym=\u2135\u0001aleph=\u2135\u0001alpha=\u03b1\u0001amacr=\u0101\u0001amalg=\u2a3f\u0001amp=&\u0001and=\u2227\u0001andand=\u2a55\u0001andd=\u2a5c\u0001andslope=\u2a58\u0001andv=\u2a5a\u0001ang=\u2220\u0001ange=\u29a4\u0001angle=\u2220\u0001angmsd=\u2221\u0001angmsdaa=\u29a8\u0001angmsdab=\u29a9\u0001angmsdac=\u29aa\u0001angmsdad=\u29ab\u0001angmsdae=\u29ac\u0001angmsdaf=\u29ad\u0001angmsdag=\u29ae\u0001angmsdah=\u29af\u0001angrt=\u221f\u0001angrtvb=\u22be\u0001angrtvbd=\u299d\u0001angsph=\u2222\u0001angst=\u00c5\u0001angzarr=\u237c\u0001aogon=\u0105\u0001aopf=\ud835\udd52\u0001ap=\u2248\u0001apE=\u2a70\u0001apacir=\u2a6f\u0001ape=\u224a\u0001apid=\u224b\u0001apos='\u0001approx=\u2248\u0001approxeq=\u224a\u0001aring=\u00e5\u0001ascr=\ud835\udcb6\u0001ast=*\u0001asymp=\u2248\u0001asympeq=\u224d\u0001atilde=\u00e3\u0001auml=\u00e4\u0001awconint=\u2233\u0001awint=\u2a11\u0001bNot=\u2aed\u0001backcong=\u224c\u0001backepsilon=\u03f6\u0001backprime=\u2035\u0001backsim=\u223d\u0001backsimeq=\u22cd\u0001barvee=\u22bd\u0001barwed=\u2305\u0001barwedge=\u2305\u0001bbrk=\u23b5\u0001bbrktbrk=\u23b6\u0001bcong=\u224c\u0001bcy=\u0431\u0001bdquo=\u201e\u0001becaus=\u2235\u0001because=\u2235\u0001bemptyv=\u29b0\u0001bepsi=\u03f6\u0001bernou=\u212c\u0001beta=\u03b2\u0001beth=\u2136\u0001between=\u226c\u0001bfr=\ud835\udd1f\u0001bigcap=\u22c2\u0001bigcirc=\u25ef\u0001bigcup=\u22c3\u0001bigodot=\u2a00\u0001bigoplus=\u2a01\u0001bigotimes=\u2a02\u0001bigsqcup=\u2a06\u0001bigstar=\u2605\u0001bigtriangledown=\u25bd\u0001bigtriangleup=\u25b3\u0001biguplus=\u2a04\u0001bigvee=\u22c1\u0001bigwedge=\u22c0\u0001bkarow=\u290d\u0001blacklozenge=\u29eb\u0001blacksquare=\u25aa\u0001blacktriangle=\u25b4\u0001blacktriangledown=\u25be\u0001blacktriangleleft=\u25c2\u0001blacktriangleright=\u25b8\u0001blank=\u2423\u0001blk12=\u2592\u0001blk14=\u2591\u0001blk34=\u2593\u0001block=\u2588\u0001bne==\u20e5\u0001bnequiv=\u2261\u20e5\u0001bnot=\u2310\u0001bopf=\ud835\udd53\u0001bot=\u22a5\u0001bottom=\u22a5\u0001bowtie=\u22c8\u0001boxDL=\u2557\u0001boxDR=\u2554\u0001boxDl=\u2556\u0001boxDr=\u2553\u0001boxH=\u2550\u0001boxHD=\u2566\u0001boxHU=\u2569\u0001boxHd=\u2564\u0001boxHu=\u2567\u0001boxUL=\u255d\u0001boxUR=\u255a\u0001boxUl=\u255c\u0001boxUr=\u2559\u0001boxV=\u2551\u0001boxVH=\u256c\u0001boxVL=\u2563\u0001boxVR=\u2560\u0001boxVh=\u256b\u0001boxVl=\u2562\u0001boxVr=\u255f\u0001boxbox=\u29c9\u0001boxdL=\u2555\u0001boxdR=\u2552\u0001boxdl=\u2510\u0001boxdr=\u250c\u0001boxh=\u2500\u0001boxhD=\u2565\u0001boxhU=\u2568\u0001boxhd=\u252c\u0001boxhu=\u2534\u0001boxminus=\u229f\u0001boxplus=\u229e\u0001boxtimes=\u22a0\u0001boxuL=\u255b\u0001boxuR=\u2558\u0001boxul=\u2518\u0001boxur=\u2514\u0001boxv=\u2502\u0001boxvH=\u256a\u0001boxvL=\u2561\u0001boxvR=\u255e\u0001boxvh=\u253c\u0001boxvl=\u2524\u0001boxvr=\u251c\u0001bprime=\u2035\u0001breve=\u02d8\u0001brvbar=\u00a6\u0001bscr=\ud835\udcb7\u0001bsemi=\u204f\u0001bsim=\u223d\u0001bsime=\u22cd\u0001bsol=\\\u0001bsolb=\u29c5\u0001bsolhsub=\u27c8\u0001bull=\u2022\u0001bullet=\u2022\u0001bump=\u224e\u0001bumpE=\u2aae\u0001bumpe=\u224f\u0001bumpeq=\u224f\u0001cacute=\u0107\u0001cap=\u2229\u0001capand=\u2a44\u0001capbrcup=\u2a49\u0001capcap=\u2a4b\u0001capcup=\u2a47\u0001capdot=\u2a40\u0001caps=\u2229\ufe00\u0001caret=\u2041\u0001caron=\u02c7\u0001ccaps=\u2a4d\u0001ccaron=\u010d\u0001ccedil=\u00e7\u0001ccirc=\u0109\u0001ccups=\u2a4c\u0001ccupssm=\u2a50\u0001cdot=\u010b\u0001cedil=\u00b8\u0001cemptyv=\u29b2\u0001cent=\u00a2\u0001centerdot=\u00b7\u0001cfr=\ud835\udd20\u0001chcy=\u0447\u0001check=\u2713\u0001checkmark=\u2713\u0001chi=\u03c7\u0001cir=\u25cb\u0001cirE=\u29c3\u0001circ=\u02c6\u0001circeq=\u2257\u0001circlearrowleft=\u21ba\u0001circlearrowright=\u21bb\u0001circledR=\u00ae\u0001circledS=\u24c8\u0001circledast=\u229b\u0001circledcirc=\u229a\u0001circleddash=\u229d\u0001cire=\u2257\u0001cirfnint=\u2a10\u0001cirmid=\u2aef\u0001cirscir=\u29c2\u0001clubs=\u2663\u0001clubsuit=\u2663\u0001colon=:\u0001colone=\u2254\u0001coloneq=\u2254\u0001comma=,\u0001commat=@\u0001comp=\u2201\u0001compfn=\u2218\u0001complement=\u2201\u0001complexes=\u2102\u0001cong=\u2245\u0001congdot=\u2a6d\u0001conint=\u222e\u0001copf=\ud835\udd54\u0001coprod=\u2210\u0001copy=\u00a9\u0001copysr=\u2117\u0001crarr=\u21b5\u0001cross=\u2717\u0001cscr=\ud835\udcb8\u0001csub=\u2acf\u0001csube=\u2ad1\u0001csup=\u2ad0\u0001csupe=\u2ad2\u0001ctdot=\u22ef\u0001cudarrl=\u2938\u0001cudarrr=\u2935\u0001cuepr=\u22de\u0001cuesc=\u22df\u0001cularr=\u21b6\u0001cularrp=\u293d\u0001cup=\u222a\u0001cupbrcap=\u2a48\u0001cupcap=\u2a46\u0001cupcup=\u2a4a\u0001cupdot=\u228d\u0001cupor=\u2a45\u0001cups=\u222a\ufe00\u0001curarr=\u21b7\u0001curarrm=\u293c\u0001curlyeqprec=\u22de\u0001curlyeqsucc=\u22df\u0001curlyvee=\u22ce\u0001curlywedge=\u22cf\u0001curren=\u00a4\u0001curvearrowleft=\u21b6\u0001curvearrowright=\u21b7\u0001cuvee=\u22ce\u0001cuwed=\u22cf\u0001cwconint=\u2232\u0001cwint=\u2231\u0001cylcty=\u232d\u0001dArr=\u21d3\u0001dHar=\u2965\u0001dagger=\u2020\u0001daleth=\u2138\u0001darr=\u2193\u0001dash=\u2010\u0001dashv=\u22a3\u0001dbkarow=\u290f\u0001dblac=\u02dd\u0001dcaron=\u010f\u0001dcy=\u0434\u0001dd=\u2146\u0001ddagger=\u2021\u0001ddarr=\u21ca\u0001ddotseq=\u2a77\u0001deg=\u00b0\u0001delta=\u03b4\u0001demptyv=\u29b1\u0001dfisht=\u297f\u0001dfr=\ud835\udd21\u0001dharl=\u21c3\u0001dharr=\u21c2\u0001diam=\u22c4\u0001diamond=\u22c4\u0001diamondsuit=\u2666\u0001diams=\u2666\u0001die=\u00a8\u0001digamma=\u03dd\u0001disin=\u22f2\u0001div=\u00f7\u0001divide=\u00f7\u0001divideontimes=\u22c7\u0001divonx=\u22c7\u0001djcy=\u0452\u0001dlcorn=\u231e\u0001dlcrop=\u230d\u0001dollar=$\u0001dopf=\ud835\udd55\u0001dot=\u02d9\u0001doteq=\u2250\u0001doteqdot=\u2251\u0001dotminus=\u2238\u0001dotplus=\u2214\u0001dotsquare=\u22a1\u0001doublebarwedge=\u2306\u0001downarrow=\u2193\u0001downdownarrows=\u21ca\u0001downharpoonleft=\u21c3\u0001downharpoonright=\u21c2\u0001drbkarow=\u2910\u0001drcorn=\u231f\u0001drcrop=\u230c\u0001dscr=\ud835\udcb9\u0001dscy=\u0455\u0001dsol=\u29f6\u0001dstrok=\u0111\u0001dtdot=\u22f1\u0001dtri=\u25bf\u0001dtrif=\u25be\u0001duarr=\u21f5\u0001duhar=\u296f\u0001dwangle=\u29a6\u0001dzcy=\u045f\u0001dzigrarr=\u27ff\u0001eDDot=\u2a77\u0001eDot=\u2251\u0001eacute=\u00e9\u0001easter=\u2a6e\u0001ecaron=\u011b\u0001ecir=\u2256\u0001ecirc=\u00ea\u0001ecolon=\u2255\u0001ecy=\u044d\u0001edot=\u0117\u0001ee=\u2147\u0001efDot=\u2252\u0001efr=\ud835\udd22\u0001eg=\u2a9a\u0001egrave=\u00e8\u0001egs=\u2a96\u0001egsdot=\u2a98\u0001el=\u2a99\u0001elinters=\u23e7\u0001ell=\u2113\u0001els=\u2a95\u0001elsdot=\u2a97\u0001emacr=\u0113\u0001empty=\u2205\u0001emptyset=\u2205\u0001emptyv=\u2205\u0001emsp13=\u2004\u0001emsp14=\u2005\u0001emsp=\u2003\u0001eng=\u014b\u0001ensp=\u2002\u0001eogon=\u0119\u0001eopf=\ud835\udd56\u0001epar=\u22d5\u0001eparsl=\u29e3\u0001eplus=\u2a71\u0001epsi=\u03b5\u0001epsilon=\u03b5\u0001epsiv=\u03f5\u0001eqcirc=\u2256\u0001eqcolon=\u2255\u0001eqsim=\u2242\u0001eqslantgtr=\u2a96\u0001eqslantless=\u2a95\u0001equals==\u0001equest=\u225f\u0001equiv=\u2261\u0001equivDD=\u2a78\u0001eqvparsl=\u29e5\u0001erDot=\u2253\u0001erarr=\u2971\u0001escr=\u212f\u0001esdot=\u2250\u0001esim=\u2242\u0001eta=\u03b7\u0001eth=\u00f0\u0001euml=\u00eb\u0001euro=\u20ac\u0001excl=!\u0001exist=\u2203\u0001expectation=\u2130\u0001exponentiale=\u2147\u0001fallingdotseq=\u2252\u0001fcy=\u0444\u0001female=\u2640\u0001ffilig=\ufb03\u0001fflig=\ufb00\u0001ffllig=\ufb04\u0001ffr=\ud835\udd23\u0001filig=\ufb01\u0001fjlig=fj\u0001flat=\u266d\u0001fllig=\ufb02\u0001fltns=\u25b1\u0001fnof=\u0192\u0001fopf=\ud835\udd57\u0001forall=\u2200\u0001fork=\u22d4\u0001forkv=\u2ad9\u0001fpartint=\u2a0d\u0001frac12=\u00bd\u0001frac13=\u2153\u0001frac14=\u00bc\u0001frac15=\u2155\u0001frac16=\u2159\u0001frac18=\u215b\u0001frac23=\u2154\u0001frac25=\u2156\u0001frac34=\u00be\u0001frac35=\u2157\u0001frac38=\u215c\u0001frac45=\u2158\u0001frac56=\u215a\u0001frac58=\u215d\u0001frac78=\u215e\u0001frasl=\u2044\u0001frown=\u2322\u0001fscr=\ud835\udcbb\u0001gE=\u2267\u0001gEl=\u2a8c\u0001gacute=\u01f5\u0001gamma=\u03b3\u0001gammad=\u03dd\u0001gap=\u2a86\u0001gbreve=\u011f\u0001gcirc=\u011d\u0001gcy=\u0433\u0001gdot=\u0121\u0001ge=\u2265\u0001gel=\u22db\u0001geq=\u2265\u0001geqq=\u2267\u0001geqslant=\u2a7e\u0001ges=\u2a7e\u0001gescc=\u2aa9\u0001gesdot=\u2a80\u0001gesdoto=\u2a82\u0001gesdotol=\u2a84\u0001gesl=\u22db\ufe00\u0001gesles=\u2a94\u0001gfr=\ud835\udd24\u0001gg=\u226b\u0001ggg=\u22d9\u0001gimel=\u2137\u0001gjcy=\u0453\u0001gl=\u2277\u0001glE=\u2a92\u0001gla=\u2aa5\u0001glj=\u2aa4\u0001gnE=\u2269\u0001gnap=\u2a8a\u0001gnapprox=\u2a8a\u0001gne=\u2a88\u0001gneq=\u2a88\u0001gneqq=\u2269\u0001gnsim=\u22e7\u0001gopf=\ud835\udd58\u0001grave=`\u0001gscr=\u210a\u0001gsim=\u2273\u0001gsime=\u2a8e\u0001gsiml=\u2a90\u0001gt=>\u0001gtcc=\u2aa7\u0001gtcir=\u2a7a\u0001gtdot=\u22d7\u0001gtlPar=\u2995\u0001gtquest=\u2a7c\u0001gtrapprox=\u2a86\u0001gtrarr=\u2978\u0001gtrdot=\u22d7\u0001gtreqless=\u22db\u0001gtreqqless=\u2a8c\u0001gtrless=\u2277\u0001gtrsim=\u2273\u0001gvertneqq=\u2269\ufe00\u0001gvnE=\u2269\ufe00\u0001hArr=\u21d4\u0001hairsp=\u200a\u0001half=\u00bd\u0001hamilt=\u210b\u0001hardcy=\u044a\u0001harr=\u2194\u0001harrcir=\u2948\u0001harrw=\u21ad\u0001hbar=\u210f\u0001hcirc=\u0125\u0001hearts=\u2665\u0001heartsuit=\u2665\u0001hellip=\u2026\u0001hercon=\u22b9\u0001hfr=\ud835\udd25\u0001hksearow=\u2925\u0001hkswarow=\u2926\u0001hoarr=\u21ff\u0001homtht=\u223b\u0001hookleftarrow=\u21a9\u0001hookrightarrow=\u21aa\u0001hopf=\ud835\udd59\u0001horbar=\u2015\u0001hscr=\ud835\udcbd\u0001hslash=\u210f\u0001hstrok=\u0127\u0001hybull=\u2043\u0001hyphen=\u2010\u0001iacute=\u00ed\u0001ic=\u2063\u0001icirc=\u00ee\u0001icy=\u0438\u0001iecy=\u0435\u0001iexcl=\u00a1\u0001iff=\u21d4\u0001ifr=\ud835\udd26\u0001igrave=\u00ec\u0001ii=\u2148\u0001iiiint=\u2a0c\u0001iiint=\u222d\u0001iinfin=\u29dc\u0001iiota=\u2129\u0001ijlig=\u0133\u0001imacr=\u012b\u0001image=\u2111\u0001imagline=\u2110\u0001imagpart=\u2111\u0001imath=\u0131\u0001imof=\u22b7\u0001imped=\u01b5\u0001in=\u2208\u0001incare=\u2105\u0001infin=\u221e\u0001infintie=\u29dd\u0001inodot=\u0131\u0001int=\u222b\u0001intcal=\u22ba\u0001integers=\u2124\u0001intercal=\u22ba\u0001intlarhk=\u2a17\u0001intprod=\u2a3c\u0001iocy=\u0451\u0001iogon=\u012f\u0001iopf=\ud835\udd5a\u0001iota=\u03b9\u0001iprod=\u2a3c\u0001iquest=\u00bf\u0001iscr=\ud835\udcbe\u0001isin=\u2208\u0001isinE=\u22f9\u0001isindot=\u22f5\u0001isins=\u22f4\u0001isinsv=\u22f3\u0001isinv=\u2208\u0001it=\u2062\u0001itilde=\u0129\u0001iukcy=\u0456\u0001iuml=\u00ef\u0001jcirc=\u0135\u0001jcy=\u0439\u0001jfr=\ud835\udd27\u0001jmath=\u0237\u0001jopf=\ud835\udd5b\u0001jscr=\ud835\udcbf\u0001jsercy=\u0458\u0001jukcy=\u0454\u0001kappa=\u03ba\u0001kappav=\u03f0\u0001kcedil=\u0137\u0001kcy=\u043a\u0001kfr=\ud835\udd28\u0001kgreen=\u0138\u0001khcy=\u0445\u0001kjcy=\u045c\u0001kopf=\ud835\udd5c\u0001kscr=\ud835\udcc0\u0001lAarr=\u21da\u0001lArr=\u21d0\u0001lAtail=\u291b\u0001lBarr=\u290e\u0001lE=\u2266\u0001lEg=\u2a8b\u0001lHar=\u2962\u0001lacute=\u013a\u0001laemptyv=\u29b4\u0001lagran=\u2112\u0001lambda=\u03bb\u0001lang=\u27e8\u0001langd=\u2991\u0001langle=\u27e8\u0001lap=\u2a85\u0001laquo=\u00ab\u0001larr=\u2190\u0001larrb=\u21e4\u0001larrbfs=\u291f\u0001larrfs=\u291d\u0001larrhk=\u21a9\u0001larrlp=\u21ab\u0001larrpl=\u2939\u0001larrsim=\u2973\u0001larrtl=\u21a2\u0001lat=\u2aab\u0001latail=\u2919\u0001late=\u2aad\u0001lates=\u2aad\ufe00\u0001lbarr=\u290c\u0001lbbrk=\u2772\u0001lbrace={\u0001lbrack=[\u0001lbrke=\u298b\u0001lbrksld=\u298f\u0001lbrkslu=\u298d\u0001lcaron=\u013e\u0001lcedil=\u013c\u0001lceil=\u2308\u0001lcub={\u0001lcy=\u043b\u0001ldca=\u2936\u0001ldquo=\u201c\u0001ldquor=\u201e\u0001ldrdhar=\u2967\u0001ldrushar=\u294b\u0001ldsh=\u21b2\u0001le=\u2264\u0001leftarrow=\u2190\u0001leftarrowtail=\u21a2\u0001leftharpoondown=\u21bd\u0001leftharpoonup=\u21bc\u0001leftleftarrows=\u21c7\u0001leftrightarrow=\u2194\u0001leftrightarrows=\u21c6\u0001leftrightharpoons=\u21cb\u0001leftrightsquigarrow=\u21ad\u0001leftthreetimes=\u22cb\u0001leg=\u22da\u0001leq=\u2264\u0001leqq=\u2266\u0001leqslant=\u2a7d\u0001les=\u2a7d\u0001lescc=\u2aa8\u0001lesdot=\u2a7f\u0001lesdoto=\u2a81\u0001lesdotor=\u2a83\u0001lesg=\u22da\ufe00\u0001lesges=\u2a93\u0001lessapprox=\u2a85\u0001lessdot=\u22d6\u0001lesseqgtr=\u22da\u0001lesseqqgtr=\u2a8b\u0001lessgtr=\u2276\u0001lesssim=\u2272\u0001lfisht=\u297c\u0001lfloor=\u230a\u0001lfr=\ud835\udd29\u0001lg=\u2276\u0001lgE=\u2a91\u0001lhard=\u21bd\u0001lharu=\u21bc\u0001lharul=\u296a\u0001lhblk=\u2584\u0001ljcy=\u0459\u0001ll=\u226a\u0001llarr=\u21c7\u0001llcorner=\u231e\u0001llhard=\u296b\u0001lltri=\u25fa\u0001lmidot=\u0140\u0001lmoust=\u23b0\u0001lmoustache=\u23b0\u0001lnE=\u2268\u0001lnap=\u2a89\u0001lnapprox=\u2a89\u0001lne=\u2a87\u0001lneq=\u2a87\u0001lneqq=\u2268\u0001lnsim=\u22e6\u0001loang=\u27ec\u0001loarr=\u21fd\u0001lobrk=\u27e6\u0001longleftarrow=\u27f5\u0001longleftrightarrow=\u27f7\u0001longmapsto=\u27fc\u0001longrightarrow=\u27f6\u0001looparrowleft=\u21ab\u0001looparrowright=\u21ac\u0001lopar=\u2985\u0001lopf=\ud835\udd5d\u0001loplus=\u2a2d\u0001lotimes=\u2a34\u0001lowast=\u2217\u0001lowbar=_\u0001loz=\u25ca\u0001lozenge=\u25ca\u0001lozf=\u29eb\u0001lpar=(\u0001lparlt=\u2993\u0001lrarr=\u21c6\u0001lrcorner=\u231f\u0001lrhar=\u21cb\u0001lrhard=\u296d\u0001lrm=\u200e\u0001lrtri=\u22bf\u0001lsaquo=\u2039\u0001lscr=\ud835\udcc1\u0001lsh=\u21b0\u0001lsim=\u2272\u0001lsime=\u2a8d\u0001lsimg=\u2a8f\u0001lsqb=[\u0001lsquo=\u2018\u0001lsquor=\u201a\u0001lstrok=\u0142\u0001lt=<\u0001ltcc=\u2aa6\u0001ltcir=\u2a79\u0001ltdot=\u22d6\u0001lthree=\u22cb\u0001ltimes=\u22c9\u0001ltlarr=\u2976\u0001ltquest=\u2a7b\u0001ltrPar=\u2996\u0001ltri=\u25c3\u0001ltrie=\u22b4\u0001ltrif=\u25c2\u0001lurdshar=\u294a\u0001luruhar=\u2966\u0001lvertneqq=\u2268\ufe00\u0001lvnE=\u2268\ufe00\u0001mDDot=\u223a\u0001macr=\u00af\u0001male=\u2642\u0001malt=\u2720\u0001maltese=\u2720\u0001map=\u21a6\u0001mapsto=\u21a6\u0001mapstodown=\u21a7\u0001mapstoleft=\u21a4\u0001mapstoup=\u21a5\u0001marker=\u25ae\u0001mcomma=\u2a29\u0001mcy=\u043c\u0001mdash=\u2014\u0001measuredangle=\u2221\u0001mfr=\ud835\udd2a\u0001mho=\u2127\u0001micro=\u00b5\u0001mid=\u2223\u0001midast=*\u0001midcir=\u2af0\u0001middot=\u00b7\u0001minus=\u2212\u0001minusb=\u229f\u0001minusd=\u2238\u0001minusdu=\u2a2a\u0001mlcp=\u2adb\u0001mldr=\u2026\u0001mnplus=\u2213\u0001models=\u22a7\u0001mopf=\ud835\udd5e\u0001mp=\u2213\u0001mscr=\ud835\udcc2\u0001mstpos=\u223e\u0001mu=\u03bc\u0001multimap=\u22b8\u0001mumap=\u22b8\u0001nGg=\u22d9\u0338\u0001nGt=\u226b\u20d2\u0001nGtv=\u226b\u0338\u0001nLeftarrow=\u21cd\u0001nLeftrightarrow=\u21ce\u0001nLl=\u22d8\u0338\u0001nLt=\u226a\u20d2\u0001nLtv=\u226a\u0338\u0001nRightarrow=\u21cf\u0001nVDash=\u22af\u0001nVdash=\u22ae\u0001nabla=\u2207\u0001nacute=\u0144\u0001nang=\u2220\u20d2\u0001nap=\u2249\u0001napE=\u2a70\u0338\u0001napid=\u224b\u0338\u0001napos=\u0149\u0001napprox=\u2249\u0001natur=\u266e\u0001natural=\u266e\u0001naturals=\u2115\u0001nbsp=\u00a0\u0001nbump=\u224e\u0338\u0001nbumpe=\u224f\u0338\u0001ncap=\u2a43\u0001ncaron=\u0148\u0001ncedil=\u0146\u0001ncong=\u2247\u0001ncongdot=\u2a6d\u0338\u0001ncup=\u2a42\u0001ncy=\u043d\u0001ndash=\u2013\u0001ne=\u2260\u0001neArr=\u21d7\u0001nearhk=\u2924\u0001nearr=\u2197\u0001nearrow=\u2197\u0001nedot=\u2250\u0338\u0001nequiv=\u2262\u0001nesear=\u2928\u0001nesim=\u2242\u0338\u0001nexist=\u2204\u0001nexists=\u2204\u0001nfr=\ud835\udd2b\u0001ngE=\u2267\u0338\u0001nge=\u2271\u0001ngeq=\u2271\u0001ngeqq=\u2267\u0338\u0001ngeqslant=\u2a7e\u0338\u0001nges=\u2a7e\u0338\u0001ngsim=\u2275\u0001ngt=\u226f\u0001ngtr=\u226f\u0001nhArr=\u21ce\u0001nharr=\u21ae\u0001nhpar=\u2af2\u0001ni=\u220b\u0001nis=\u22fc\u0001nisd=\u22fa\u0001niv=\u220b\u0001njcy=\u045a\u0001nlArr=\u21cd\u0001nlE=\u2266\u0338\u0001nlarr=\u219a\u0001nldr=\u2025\u0001nle=\u2270\u0001nleftarrow=\u219a\u0001nleftrightarrow=\u21ae\u0001nleq=\u2270\u0001nleqq=\u2266\u0338\u0001nleqslant=\u2a7d\u0338\u0001nles=\u2a7d\u0338\u0001nless=\u226e\u0001nlsim=\u2274\u0001nlt=\u226e\u0001nltri=\u22ea\u0001nltrie=\u22ec\u0001nmid=\u2224\u0001nopf=\ud835\udd5f\u0001not=\u00ac\u0001notin=\u2209\u0001notinE=\u22f9\u0338\u0001notindot=\u22f5\u0338\u0001notinva=\u2209\u0001notinvb=\u22f7\u0001notinvc=\u22f6\u0001notni=\u220c\u0001notniva=\u220c\u0001notnivb=\u22fe\u0001notnivc=\u22fd\u0001npar=\u2226\u0001nparallel=\u2226\u0001nparsl=\u2afd\u20e5\u0001npart=\u2202\u0338\u0001npolint=\u2a14\u0001npr=\u2280\u0001nprcue=\u22e0\u0001npre=\u2aaf\u0338\u0001nprec=\u2280\u0001npreceq=\u2aaf\u0338\u0001nrArr=\u21cf\u0001nrarr=\u219b\u0001nrarrc=\u2933\u0338\u0001nrarrw=\u219d\u0338\u0001nrightarrow=\u219b\u0001nrtri=\u22eb\u0001nrtrie=\u22ed\u0001nsc=\u2281\u0001nsccue=\u22e1\u0001nsce=\u2ab0\u0338\u0001nscr=\ud835\udcc3\u0001nshortmid=\u2224\u0001nshortparallel=\u2226\u0001nsim=\u2241\u0001nsime=\u2244\u0001nsimeq=\u2244\u0001nsmid=\u2224\u0001nspar=\u2226\u0001nsqsube=\u22e2\u0001nsqsupe=\u22e3\u0001nsub=\u2284\u0001nsubE=\u2ac5\u0338\u0001nsube=\u2288\u0001nsubset=\u2282\u20d2\u0001nsubseteq=\u2288\u0001nsubseteqq=\u2ac5\u0338\u0001nsucc=\u2281\u0001nsucceq=\u2ab0\u0338\u0001nsup=\u2285\u0001nsupE=\u2ac6\u0338\u0001nsupe=\u2289\u0001nsupset=\u2283\u20d2\u0001nsupseteq=\u2289\u0001nsupseteqq=\u2ac6\u0338\u0001ntgl=\u2279\u0001ntilde=\u00f1\u0001ntlg=\u2278\u0001ntriangleleft=\u22ea\u0001ntrianglelefteq=\u22ec\u0001ntriangleright=\u22eb\u0001ntrianglerighteq=\u22ed\u0001nu=\u03bd\u0001num=#\u0001numero=\u2116\u0001numsp=\u2007\u0001nvDash=\u22ad\u0001nvHarr=\u2904\u0001nvap=\u224d\u20d2\u0001nvdash=\u22ac\u0001nvge=\u2265\u20d2\u0001nvgt=>\u20d2\u0001nvinfin=\u29de\u0001nvlArr=\u2902\u0001nvle=\u2264\u20d2\u0001nvlt=<\u20d2\u0001nvltrie=\u22b4\u20d2\u0001nvrArr=\u2903\u0001nvrtrie=\u22b5\u20d2\u0001nvsim=\u223c\u20d2\u0001nwArr=\u21d6\u0001nwarhk=\u2923\u0001nwarr=\u2196\u0001nwarrow=\u2196\u0001nwnear=\u2927\u0001oS=\u24c8\u0001oacute=\u00f3\u0001oast=\u229b\u0001ocir=\u229a\u0001ocirc=\u00f4\u0001ocy=\u043e\u0001odash=\u229d\u0001odblac=\u0151\u0001odiv=\u2a38\u0001odot=\u2299\u0001odsold=\u29bc\u0001oelig=\u0153\u0001ofcir=\u29bf\u0001ofr=\ud835\udd2c\u0001ogon=\u02db\u0001ograve=\u00f2\u0001ogt=\u29c1\u0001ohbar=\u29b5\u0001ohm=\u03a9\u0001oint=\u222e\u0001olarr=\u21ba\u0001olcir=\u29be\u0001olcross=\u29bb\u0001oline=\u203e\u0001olt=\u29c0\u0001omacr=\u014d\u0001omega=\u03c9\u0001omicron=\u03bf\u0001omid=\u29b6\u0001ominus=\u2296\u0001oopf=\ud835\udd60\u0001opar=\u29b7\u0001operp=\u29b9\u0001oplus=\u2295\u0001or=\u2228\u0001orarr=\u21bb\u0001ord=\u2a5d\u0001order=\u2134\u0001orderof=\u2134\u0001ordf=\u00aa\u0001ordm=\u00ba\u0001origof=\u22b6\u0001oror=\u2a56\u0001orslope=\u2a57\u0001orv=\u2a5b\u0001oscr=\u2134\u0001oslash=\u00f8\u0001osol=\u2298\u0001otilde=\u00f5\u0001otimes=\u2297\u0001otimesas=\u2a36\u0001ouml=\u00f6\u0001ovbar=\u233d\u0001par=\u2225\u0001para=\u00b6\u0001parallel=\u2225\u0001parsim=\u2af3\u0001parsl=\u2afd\u0001part=\u2202\u0001pcy=\u043f\u0001percnt=%\u0001period=.\u0001permil=\u2030\u0001perp=\u22a5\u0001pertenk=\u2031\u0001pfr=\ud835\udd2d\u0001phi=\u03c6\u0001phiv=\u03d5\u0001phmmat=\u2133\u0001phone=\u260e\u0001pi=\u03c0\u0001pitchfork=\u22d4\u0001piv=\u03d6\u0001planck=\u210f\u0001planckh=\u210e\u0001plankv=\u210f\u0001plus=+\u0001plusacir=\u2a23\u0001plusb=\u229e\u0001pluscir=\u2a22\u0001plusdo=\u2214\u0001plusdu=\u2a25\u0001pluse=\u2a72\u0001plusmn=\u00b1\u0001plussim=\u2a26\u0001plustwo=\u2a27\u0001pm=\u00b1\u0001pointint=\u2a15\u0001popf=\ud835\udd61\u0001pound=\u00a3\u0001pr=\u227a\u0001prE=\u2ab3\u0001prap=\u2ab7\u0001prcue=\u227c\u0001pre=\u2aaf\u0001prec=\u227a\u0001precapprox=\u2ab7\u0001preccurlyeq=\u227c\u0001preceq=\u2aaf\u0001precnapprox=\u2ab9\u0001precneqq=\u2ab5\u0001precnsim=\u22e8\u0001precsim=\u227e\u0001prime=\u2032\u0001primes=\u2119\u0001prnE=\u2ab5\u0001prnap=\u2ab9\u0001prnsim=\u22e8\u0001prod=\u220f\u0001profalar=\u232e\u0001profline=\u2312\u0001profsurf=\u2313\u0001prop=\u221d\u0001propto=\u221d\u0001prsim=\u227e\u0001prurel=\u22b0\u0001pscr=\ud835\udcc5\u0001psi=\u03c8\u0001puncsp=\u2008\u0001qfr=\ud835\udd2e\u0001qint=\u2a0c\u0001qopf=\ud835\udd62\u0001qprime=\u2057\u0001qscr=\ud835\udcc6\u0001quaternions=\u210d\u0001quatint=\u2a16\u0001quest=?\u0001questeq=\u225f\u0001quot=\"\u0001rAarr=\u21db\u0001rArr=\u21d2\u0001rAtail=\u291c\u0001rBarr=\u290f\u0001rHar=\u2964\u0001race=\u223d\u0331\u0001racute=\u0155\u0001radic=\u221a\u0001raemptyv=\u29b3\u0001rang=\u27e9\u0001rangd=\u2992\u0001range=\u29a5\u0001rangle=\u27e9\u0001raquo=\u00bb\u0001rarr=\u2192\u0001rarrap=\u2975\u0001rarrb=\u21e5\u0001rarrbfs=\u2920\u0001rarrc=\u2933\u0001rarrfs=\u291e\u0001rarrhk=\u21aa\u0001rarrlp=\u21ac\u0001rarrpl=\u2945\u0001rarrsim=\u2974\u0001rarrtl=\u21a3\u0001rarrw=\u219d\u0001ratail=\u291a\u0001ratio=\u2236\u0001rationals=\u211a\u0001rbarr=\u290d\u0001rbbrk=\u2773\u0001rbrace=}\u0001rbrack=]\u0001rbrke=\u298c\u0001rbrksld=\u298e\u0001rbrkslu=\u2990\u0001rcaron=\u0159\u0001rcedil=\u0157\u0001rceil=\u2309\u0001rcub=}\u0001rcy=\u0440\u0001rdca=\u2937\u0001rdldhar=\u2969\u0001rdquo=\u201d\u0001rdquor=\u201d\u0001rdsh=\u21b3\u0001real=\u211c\u0001realine=\u211b\u0001realpart=\u211c\u0001reals=\u211d\u0001rect=\u25ad\u0001reg=\u00ae\u0001rfisht=\u297d\u0001rfloor=\u230b\u0001rfr=\ud835\udd2f\u0001rhard=\u21c1\u0001rharu=\u21c0\u0001rharul=\u296c\u0001rho=\u03c1\u0001rhov=\u03f1\u0001rightarrow=\u2192\u0001rightarrowtail=\u21a3\u0001rightharpoondown=\u21c1\u0001rightharpoonup=\u21c0\u0001rightleftarrows=\u21c4\u0001rightleftharpoons=\u21cc\u0001rightrightarrows=\u21c9\u0001rightsquigarrow=\u219d\u0001rightthreetimes=\u22cc\u0001ring=\u02da\u0001risingdotseq=\u2253\u0001rlarr=\u21c4\u0001rlhar=\u21cc\u0001rlm=\u200f\u0001rmoust=\u23b1\u0001rmoustache=\u23b1\u0001rnmid=\u2aee\u0001roang=\u27ed\u0001roarr=\u21fe\u0001robrk=\u27e7\u0001ropar=\u2986\u0001ropf=\ud835\udd63\u0001roplus=\u2a2e\u0001rotimes=\u2a35\u0001rpar=)\u0001rpargt=\u2994\u0001rppolint=\u2a12\u0001rrarr=\u21c9\u0001rsaquo=\u203a\u0001rscr=\ud835\udcc7\u0001rsh=\u21b1\u0001rsqb=]\u0001rsquo=\u2019\u0001rsquor=\u2019\u0001rthree=\u22cc\u0001rtimes=\u22ca\u0001rtri=\u25b9\u0001rtrie=\u22b5\u0001rtrif=\u25b8\u0001rtriltri=\u29ce\u0001ruluhar=\u2968\u0001rx=\u211e\u0001sacute=\u015b\u0001sbquo=\u201a\u0001sc=\u227b\u0001scE=\u2ab4\u0001scap=\u2ab8\u0001scaron=\u0161\u0001sccue=\u227d\u0001sce=\u2ab0\u0001scedil=\u015f\u0001scirc=\u015d\u0001scnE=\u2ab6\u0001scnap=\u2aba\u0001scnsim=\u22e9\u0001scpolint=\u2a13\u0001scsim=\u227f\u0001scy=\u0441\u0001sdot=\u22c5\u0001sdotb=\u22a1\u0001sdote=\u2a66\u0001seArr=\u21d8\u0001searhk=\u2925\u0001searr=\u2198\u0001searrow=\u2198\u0001sect=\u00a7\u0001semi=;\u0001seswar=\u2929\u0001setminus=\u2216\u0001setmn=\u2216\u0001sext=\u2736\u0001sfr=\ud835\udd30\u0001sfrown=\u2322\u0001sharp=\u266f\u0001shchcy=\u0449\u0001shcy=\u0448\u0001shortmid=\u2223\u0001shortparallel=\u2225\u0001shy=\u00ad\u0001sigma=\u03c3\u0001sigmaf=\u03c2\u0001sigmav=\u03c2\u0001sim=\u223c\u0001simdot=\u2a6a\u0001sime=\u2243\u0001simeq=\u2243\u0001simg=\u2a9e\u0001simgE=\u2aa0\u0001siml=\u2a9d\u0001simlE=\u2a9f\u0001simne=\u2246\u0001simplus=\u2a24\u0001simrarr=\u2972\u0001slarr=\u2190\u0001smallsetminus=\u2216\u0001smashp=\u2a33\u0001smeparsl=\u29e4\u0001smid=\u2223\u0001smile=\u2323\u0001smt=\u2aaa\u0001smte=\u2aac\u0001smtes=\u2aac\ufe00\u0001softcy=\u044c\u0001sol=/\u0001solb=\u29c4\u0001solbar=\u233f\u0001sopf=\ud835\udd64\u0001spades=\u2660\u0001spadesuit=\u2660\u0001spar=\u2225\u0001sqcap=\u2293\u0001sqcaps=\u2293\ufe00\u0001sqcup=\u2294\u0001sqcups=\u2294\ufe00\u0001sqsub=\u228f\u0001sqsube=\u2291\u0001sqsubset=\u228f\u0001sqsubseteq=\u2291\u0001sqsup=\u2290\u0001sqsupe=\u2292\u0001sqsupset=\u2290\u0001sqsupseteq=\u2292\u0001squ=\u25a1\u0001square=\u25a1\u0001squarf=\u25aa\u0001squf=\u25aa\u0001srarr=\u2192\u0001sscr=\ud835\udcc8\u0001ssetmn=\u2216\u0001ssmile=\u2323\u0001sstarf=\u22c6\u0001star=\u2606\u0001starf=\u2605\u0001straightepsilon=\u03f5\u0001straightphi=\u03d5\u0001strns=\u00af\u0001sub=\u2282\u0001subE=\u2ac5\u0001subdot=\u2abd\u0001sube=\u2286\u0001subedot=\u2ac3\u0001submult=\u2ac1\u0001subnE=\u2acb\u0001subne=\u228a\u0001subplus=\u2abf\u0001subrarr=\u2979\u0001subset=\u2282\u0001subseteq=\u2286\u0001subseteqq=\u2ac5\u0001subsetneq=\u228a\u0001subsetneqq=\u2acb\u0001subsim=\u2ac7\u0001subsub=\u2ad5\u0001subsup=\u2ad3\u0001succ=\u227b\u0001succapprox=\u2ab8\u0001succcurlyeq=\u227d\u0001succeq=\u2ab0\u0001succnapprox=\u2aba\u0001succneqq=\u2ab6\u0001succnsim=\u22e9\u0001succsim=\u227f\u0001sum=\u2211\u0001sung=\u266a\u0001sup1=\u00b9\u0001sup2=\u00b2\u0001sup3=\u00b3\u0001sup=\u2283\u0001supE=\u2ac6\u0001supdot=\u2abe\u0001supdsub=\u2ad8\u0001supe=\u2287\u0001supedot=\u2ac4\u0001suphsol=\u27c9\u0001suphsub=\u2ad7\u0001suplarr=\u297b\u0001supmult=\u2ac2\u0001supnE=\u2acc\u0001supne=\u228b\u0001supplus=\u2ac0\u0001supset=\u2283\u0001supseteq=\u2287\u0001supseteqq=\u2ac6\u0001supsetneq=\u228b\u0001supsetneqq=\u2acc\u0001supsim=\u2ac8\u0001supsub=\u2ad4\u0001supsup=\u2ad6\u0001swArr=\u21d9\u0001swarhk=\u2926\u0001swarr=\u2199\u0001swarrow=\u2199\u0001swnwar=\u292a\u0001szlig=\u00df\u0001target=\u2316\u0001tau=\u03c4\u0001tbrk=\u23b4\u0001tcaron=\u0165\u0001tcedil=\u0163\u0001tcy=\u0442\u0001tdot=\u20db\u0001telrec=\u2315\u0001tfr=\ud835\udd31\u0001there4=\u2234\u0001therefore=\u2234\u0001theta=\u03b8\u0001thetasym=\u03d1\u0001thetav=\u03d1\u0001thickapprox=\u2248\u0001thicksim=\u223c\u0001thinsp=\u2009\u0001thkap=\u2248\u0001thksim=\u223c\u0001thorn=\u00fe\u0001tilde=\u02dc\u0001times=\u00d7\u0001timesb=\u22a0\u0001timesbar=\u2a31\u0001timesd=\u2a30\u0001tint=\u222d\u0001toea=\u2928\u0001top=\u22a4\u0001topbot=\u2336\u0001topcir=\u2af1\u0001topf=\ud835\udd65\u0001topfork=\u2ada\u0001tosa=\u2929\u0001tprime=\u2034\u0001trade=\u2122\u0001triangle=\u25b5\u0001triangledown=\u25bf\u0001triangleleft=\u25c3\u0001trianglelefteq=\u22b4\u0001triangleq=\u225c\u0001triangleright=\u25b9\u0001trianglerighteq=\u22b5\u0001tridot=\u25ec\u0001trie=\u225c\u0001triminus=\u2a3a\u0001triplus=\u2a39\u0001trisb=\u29cd\u0001tritime=\u2a3b\u0001trpezium=\u23e2\u0001tscr=\ud835\udcc9\u0001tscy=\u0446\u0001tshcy=\u045b\u0001tstrok=\u0167\u0001twixt=\u226c\u0001twoheadleftarrow=\u219e\u0001twoheadrightarrow=\u21a0\u0001uArr=\u21d1\u0001uHar=\u2963\u0001uacute=\u00fa\u0001uarr=\u2191\u0001ubrcy=\u045e\u0001ubreve=\u016d\u0001ucirc=\u00fb\u0001ucy=\u0443\u0001udarr=\u21c5\u0001udblac=\u0171\u0001udhar=\u296e\u0001ufisht=\u297e\u0001ufr=\ud835\udd32\u0001ugrave=\u00f9\u0001uharl=\u21bf\u0001uharr=\u21be\u0001uhblk=\u2580\u0001ulcorn=\u231c\u0001ulcorner=\u231c\u0001ulcrop=\u230f\u0001ultri=\u25f8\u0001umacr=\u016b\u0001uml=\u00a8\u0001uogon=\u0173\u0001uopf=\ud835\udd66\u0001uparrow=\u2191\u0001updownarrow=\u2195\u0001upharpoonleft=\u21bf\u0001upharpoonright=\u21be\u0001uplus=\u228e\u0001upsi=\u03c5\u0001upsih=\u03d2\u0001upsilon=\u03c5\u0001upuparrows=\u21c8\u0001urcorn=\u231d\u0001urcorner=\u231d\u0001urcrop=\u230e\u0001uring=\u016f\u0001urtri=\u25f9\u0001uscr=\ud835\udcca\u0001utdot=\u22f0\u0001utilde=\u0169\u0001utri=\u25b5\u0001utrif=\u25b4\u0001uuarr=\u21c8\u0001uuml=\u00fc\u0001uwangle=\u29a7\u0001vArr=\u21d5\u0001vBar=\u2ae8\u0001vBarv=\u2ae9\u0001vDash=\u22a8\u0001vangrt=\u299c\u0001varepsilon=\u03f5\u0001varkappa=\u03f0\u0001varnothing=\u2205\u0001varphi=\u03d5\u0001varpi=\u03d6\u0001varpropto=\u221d\u0001varr=\u2195\u0001varrho=\u03f1\u0001varsigma=\u03c2\u0001varsubsetneq=\u228a\ufe00\u0001varsubsetneqq=\u2acb\ufe00\u0001varsupsetneq=\u228b\ufe00\u0001varsupsetneqq=\u2acc\ufe00\u0001vartheta=\u03d1\u0001vartriangleleft=\u22b2\u0001vartriangleright=\u22b3\u0001vcy=\u0432\u0001vdash=\u22a2\u0001vee=\u2228\u0001veebar=\u22bb\u0001veeeq=\u225a\u0001vellip=\u22ee\u0001verbar=|\u0001vert=|\u0001vfr=\ud835\udd33\u0001vltri=\u22b2\u0001vnsub=\u2282\u20d2\u0001vnsup=\u2283\u20d2\u0001vopf=\ud835\udd67\u0001vprop=\u221d\u0001vrtri=\u22b3\u0001vscr=\ud835\udccb\u0001vsubnE=\u2acb\ufe00\u0001vsubne=\u228a\ufe00\u0001vsupnE=\u2acc\ufe00\u0001vsupne=\u228b\ufe00\u0001vzigzag=\u299a\u0001wcirc=\u0175\u0001wedbar=\u2a5f\u0001wedge=\u2227\u0001wedgeq=\u2259\u0001weierp=\u2118\u0001wfr=\ud835\udd34\u0001wopf=\ud835\udd68\u0001wp=\u2118\u0001wr=\u2240\u0001wreath=\u2240\u0001wscr=\ud835\udccc\u0001xcap=\u22c2\u0001xcirc=\u25ef\u0001xcup=\u22c3\u0001xdtri=\u25bd\u0001xfr=\ud835\udd35\u0001xhArr=\u27fa\u0001xharr=\u27f7\u0001xi=\u03be\u0001xlArr=\u27f8\u0001xlarr=\u27f5\u0001xmap=\u27fc\u0001xnis=\u22fb\u0001xodot=\u2a00\u0001xopf=\ud835\udd69\u0001xoplus=\u2a01\u0001xotime=\u2a02\u0001xrArr=\u27f9\u0001xrarr=\u27f6\u0001xscr=\ud835\udccd\u0001xsqcup=\u2a06\u0001xuplus=\u2a04\u0001xutri=\u25b3\u0001xvee=\u22c1\u0001xwedge=\u22c0\u0001yacute=\u00fd\u0001yacy=\u044f\u0001ycirc=\u0177\u0001ycy=\u044b\u0001yen=\u00a5\u0001yfr=\ud835\udd36\u0001yicy=\u0457\u0001yopf=\ud835\udd6a\u0001yscr=\ud835\udcce\u0001yucy=\u044e\u0001yuml=\u00ff\u0001zacute=\u017a\u0001zcaron=\u017e\u0001zcy=\u0437\u0001zdot=\u017c\u0001zeetrf=\u2128\u0001zeta=\u03b6\u0001zfr=\ud835\udd37\u0001zhcy=\u0436\u0001zigrarr=\u21dd\u0001zopf=\ud835\udd6b\u0001zscr=\ud835\udccf\u0001zwj=\u200d\u0001zwnj=\u200c".split('\u0001')) {
      const at = pair.indexOf('=');
      table[pair.slice(0, at)] = pair.slice(at + 1);
    }
    return table;
  })();
  // The closed set this renderer always decoded case-insensitively.
  const LEGACY_ENTITIES = { amp: '&', lt: '<', gt: '>', quot: '"', apos: "'", nbsp: '\u00A0' };
  const HTML_TAG_RE = /<\/?([A-Za-z][A-Za-z0-9:-]*)\b([^>]*?)(\/?)\s*>/;
  const HTML_MAP = {
    b: 'strong', i: 'em', s: 'del', strong: 'strong', em: 'em', del: 'del',
    h1: 'h1', h2: 'h2', h3: 'h3', h4: 'h4', h5: 'h5', h6: 'h6',
    p: 'p', div: 'div', span: 'span', small: 'small', br: 'br', hr: 'hr',
    ul: 'ul', ol: 'ol', li: 'li', table: 'table', thead: 'thead', tbody: 'tbody',
    tr: 'tr', th: 'th', td: 'td', code: 'code', pre: 'pre', blockquote: 'blockquote', a: 'a',
  };
  const HTML_VOID = { br: 1, hr: 1 };
  // REQ-PAP-312 / DET-PAP-307 (issue #1337): elements nested deeper than this
  // keep their text but not their tags, so no engine's stack depth decides
  // whether a reply renders.
  const HTML_MAX_DEPTH = 64;
  const HTML_DROP = {
    script: 1, img: 1, iframe: 1, svg: 1, object: 1, embed: 1, form: 1, input: 1,
    textarea: 1, button: 1, video: 1, audio: 1, canvas: 1, link: 1, meta: 1, style: 1,
  };
  const CSS_OK = new Set([
    'display', 'flex-direction', 'flex-wrap', 'flex', 'flex-grow', 'flex-shrink', 'flex-basis',
    'justify-content', 'align-items', 'align-content', 'align-self', 'place-items', 'place-content',
    'gap', 'row-gap', 'column-gap', 'grid', 'grid-template-columns', 'grid-template-rows',
    'grid-template-areas', 'grid-auto-flow', 'grid-column', 'grid-row', 'grid-area',
    'padding', 'padding-top', 'padding-right', 'padding-bottom', 'padding-left',
    'padding-block', 'padding-inline', 'margin', 'margin-top', 'margin-right', 'margin-bottom',
    'margin-left', 'margin-block', 'margin-inline', 'width', 'height', 'max-width', 'max-height',
    'min-width', 'min-height', 'max-inline-size', 'inline-size', 'block-size', 'color',
    'background', 'background-color', 'border', 'border-width', 'border-style', 'border-color',
    'border-radius', 'border-collapse', 'border-spacing', 'box-sizing', 'font', 'font-family',
    'font-size', 'font-weight', 'font-style', 'line-height', 'letter-spacing', 'text-align',
    'text-decoration', 'text-transform', 'white-space', 'overflow', 'overflow-x', 'overflow-y',
    'opacity', 'box-shadow', 'vertical-align', 'list-style-type', 'word-break', 'overflow-wrap',
    'aspect-ratio',
  ]);

  const PAPYRUS_REF_RE = /^papyrus:(doc|folder)\/([a-z0-9][a-z0-9-]{0,63})$/;
  let mdScope = 0;
  let htmlReconstructed = false;
  let htmlAllowed = true;
  let internalLinkResolver = null;

  // Issue #898: one pass over numeric and named references, so a decoded
  // `&` never starts another reference (`&#38;lt;` and `&amp;lt;` both read
  // `&lt;`). Unknown or invalid references stay exactly as written.
  function decodeEntities(text) {
    return String(text).replace(/&(?:#x([0-9a-f]{1,8})|#([0-9]{1,10})|([A-Za-z][A-Za-z0-9]{1,31}));/gi, (whole, hex, decimal, name) => {
      if (name) {
        const mapped = NAMED_ENTITIES[name] ?? LEGACY_ENTITIES[name.toLowerCase()];
        return mapped == null ? whole : mapped;
      }
      const value = Number.parseInt(hex || decimal, hex ? 16 : 10);
      return value > 0 && value <= 0x10ffff && !(value >= 0xd800 && value <= 0xdfff)
        ? String.fromCodePoint(value) : whole;
    });
  }

  function plainText(doc, text) {
    const decoded = decodeEntities(text).replace(/\\([\\`*_[\]{}()#+.!|<>$~-])/g, '$1');
    return doc.createTextNode(decoded);
  }

  function parseAttrs(raw) {
    const out = { className: '', id: '', href: '', style: '' };
    const re = /([A-Za-z_:][\w:.-]*)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|(\S+)))?/g;
    let m;
    while ((m = re.exec(String(raw)))) {
      const name = m[1].toLowerCase();
      const val = m[2] != null ? m[2] : m[3] != null ? m[3] : (m[4] || '');
      if (name === 'class') {
        out.className = val.split(/\s+/).filter((c) => /^[A-Za-z_][\w-]*$/.test(c)).join(' ');
      } else if (name === 'id' && /^[A-Za-z_][\w-]*$/.test(val)) out.id = 'user-content-' + val;
      else if (name === 'href') out.href = val;
      else if (name === 'style') out.style = val;
    }
    return out;
  }

  function stripCssComments(raw) {
    const s = String(raw);
    let out = '';
    let quote = '';
    for (let i = 0; i < s.length; i++) {
      const ch = s[i];
      if (quote) {
        out += ch;
        if (ch === '\\' && i + 1 < s.length) {
          out += s[++i];
        } else if (ch === quote || ch === '\n' || ch === '\r') {
          quote = '';
        }
        continue;
      }
      if (ch === '"' || ch === "'") {
        quote = ch;
        out += ch;
        continue;
      }
      if (ch === '/' && s[i + 1] === '*') {
        const end = s.indexOf('*/', i + 2);
        out += ' ';
        if (end < 0) break;
        i = end + 1;
        continue;
      }
      out += ch;
    }
    return out;
  }

  function sanitizeDeclarations(body) {
    const cleaned = stripCssComments(body);
    const kept = [];
    cleaned.split(';').forEach((chunk) => {
      const idx = chunk.indexOf(':');
      if (idx < 0) return;
      const prop = chunk.slice(0, idx).trim().toLowerCase();
      const value = chunk.slice(idx + 1).trim();
      if (!prop || !value || !CSS_OK.has(prop)) return;
      if (/[{}\\/<>]|url\s*\(|expression\s*\(|javascript:|behaviour|behavior|-moz-binding|@import|\bv(?:w|h|min|max)\b/i.test(value)) return;
      // Reject unclosed string literals inside a declaration value.
      let quote = '';
      for (let i = 0; i < value.length; i++) {
        const ch = value[i];
        if (quote) {
          if (ch === '\n' || ch === '\r') return;
          if (ch === quote) quote = '';
        } else if (ch === '"' || ch === "'") {
          quote = ch;
        }
      }
      if (quote) return;
      kept.push(prop + ': ' + value);
    });
    return kept.join('; ');
  }

  function scopeSelectorList(rawSelector, prefix) {
    const s = String(rawSelector).trim();
    if (!s || /[{}<>\\;@]/.test(s)) return '';
    const parts = [];
    let cur = '';
    let quote = '';
    let paren = 0;
    let bracket = 0;
    for (let i = 0; i < s.length; i++) {
      const ch = s[i];
      if (quote) {
        if (ch === '\n' || ch === '\r') return '';
        cur += ch;
        if (ch === quote) quote = '';
        continue;
      }
      if (ch === '"' || ch === "'") {
        quote = ch;
        cur += ch;
        continue;
      }
      if (ch === '(') { paren++; cur += ch; continue; }
      if (ch === ')') { if (--paren < 0) return ''; cur += ch; continue; }
      if (ch === '[') { bracket++; cur += ch; continue; }
      if (ch === ']') { if (--bracket < 0) return ''; cur += ch; continue; }
      if (ch === ',' && paren === 0 && bracket === 0) {
        const trimmed = cur.trim();
        if (!trimmed) return '';
        parts.push(trimmed);
        cur = '';
        continue;
      }
      if (ch === '#' && !quote) {
        const idMatch = /^#([A-Za-z_][\w-]*)/.exec(s.slice(i));
        if (idMatch) {
          cur += '#user-content-' + idMatch[1];
          i += idMatch[0].length - 1;
          continue;
        }
      }
      cur += ch;
    }
    if (quote || paren !== 0 || bracket !== 0) return '';
    const tail = cur.trim();
    if (!tail) return '';
    parts.push(tail);
    return parts.map((sel) => prefix + ' ' + sel).join(', ');
  }

  function sanitizeCss(css, scope) {
    const prefix = '.md-html[data-md-scope="' + scope + '"]';
    const src = stripCssComments(css);
    function findOutsideQuotes(from, end, target) {
      let quote = '';
      for (let i = from; i < end; i++) {
        const ch = src[i];
        if (quote) {
          if (ch === '\\' && i + 1 < end) { i++; continue; }
          if (ch === quote || ch === '\n' || ch === '\r') quote = '';
          continue;
        }
        if (ch === '"' || ch === "'") { quote = ch; continue; }
        if (ch === target) return i;
      }
      return -1;
    }
    function findMatchingBrace(openBrace, end) {
      let depth = 1;
      let quote = '';
      for (let i = openBrace + 1; i < end; i++) {
        const ch = src[i];
        if (quote) {
          if (ch === '\\' && i + 1 < end) { i++; continue; }
          if (ch === quote || ch === '\n' || ch === '\r') quote = '';
          continue;
        }
        if (ch === '"' || ch === "'") { quote = ch; continue; }
        if (ch === '{') depth++;
        else if (ch === '}') {
          depth--;
          if (depth === 0) return i;
        }
      }
      return -1;
    }
    function skipAtRule(from, end) {
      if (src[from] !== '@') return from;
      if (/^@media\b/i.test(src.slice(from, end))) return from;
      const semi = findOutsideQuotes(from, end, ';');
      const brace = findOutsideQuotes(from, end, '{');
      if (semi >= 0 && (brace < 0 || semi < brace)) return semi + 1;
      if (brace >= 0) {
        const close = findMatchingBrace(brace, end);
        return close >= 0 ? close + 1 : end;
      }
      return end;
    }
    function parseBlock(start, end) {
      let i = start;
      let local = '';
      while (i < end) {
        while (i < end && /\s/.test(src[i])) i++;
        if (i >= end) break;
        const skipped = skipAtRule(i, end);
        if (skipped !== i) { i = skipped; continue; }
        if (/^@media\b/i.test(src.slice(i, end))) {
          const brace = findOutsideQuotes(i, end, '{');
          if (brace < 0) break;
          const cond = src.slice(i, brace).trim();
          const close = findMatchingBrace(brace, end);
          if (close < 0) break;
          if (!/[{}<>\\;]/.test(cond)) {
            const inner = parseBlock(brace + 1, close);
            if (inner.trim()) local += cond + ' {\n' + inner + '}\n';
          }
          i = close + 1;
          continue;
        }
        const brace = findOutsideQuotes(i, end, '{');
        if (brace < 0) break;
        const close = findMatchingBrace(brace, end);
        if (close < 0) break;
        const prefixed = scopeSelectorList(src.slice(i, brace), prefix);
        const decls = sanitizeDeclarations(src.slice(brace + 1, close));
        if (prefixed && decls) {
          local += prefixed + ' { ' + decls + ' }\n';
        }
        i = close + 1;
      }
      return local;
    }
    return parseBlock(0, src.length);
  }

  function wrapScoped(doc, frag, css) {
    const scope = ++mdScope;
    const wrap = doc.createElement('div');
    wrap.setAttribute('class', 'md-html');
    wrap.setAttribute('data-md-scope', String(scope));
    if (css && String(css).trim()) {
      const style = doc.createElement('style');
      style.textContent = sanitizeCss(css, scope);
      wrap.appendChild(style);
    }
    Array.prototype.slice.call(frag.childNodes || []).forEach((node) => wrap.appendChild(node));
    const out = doc.createDocumentFragment();
    out.appendChild(wrap);
    return out;
  }

  function applyAttrs(node, attrs, extraDecls) {
    if (attrs.className) node.setAttribute('class', attrs.className);
    if (attrs.id) node.setAttribute('id', attrs.id);
    const decls = [sanitizeDeclarations(attrs.style), extraDecls].filter(Boolean).join('; ');
    if (decls) node.setAttribute('style', decls);
  }

  function findClose(text, name, from) {
    const re = new RegExp('<(\\/?)(' + name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + ')\\b([^>]*?)(\\/?)\\s*>', 'gi');
    re.lastIndex = from;
    let depth = 1;
    let m;
    while ((m = re.exec(text))) {
      const closing = m[1] === '/';
      const self = m[4] === '/';
      if (!closing && self) continue;
      if (closing) depth--;
      else depth++;
      if (depth === 0) return { start: m.index, end: m.index + m[0].length };
    }
    return null;
  }

  function htmlNodes(doc, text, depth = 0) {
    const out = [];
    let i = 0;
    while (i < text.length) {
      const slice = text.slice(i);
      const m = HTML_TAG_RE.exec(slice);
      if (!m) {
        if (slice) out.push(...mdInline(doc, slice));
        break;
      }
      if (m.index > 0) out.push(...mdInline(doc, slice.slice(0, m.index)));
      const raw = m[0];
      const name = m[1].toLowerCase();
      const closing = raw.charAt(1) === '/';
      const selfClosing = m[3] === '/' || HTML_VOID[name];
      const abs = i + m.index;
      const after = abs + raw.length;
      if (closing) { i = after; continue; }
      if (HTML_DROP[name]) {
        if (name === 'script' || name === 'style') {
          const close = findClose(text, name, after);
          if (!close) {
            out.push(plainText(doc, text.slice(abs)));
            break;
          }
          i = close.end;
        } else i = after;
        continue;
      }
      const mapped = HTML_MAP[name];
      if (!mapped || depth >= HTML_MAX_DEPTH) { i = after; continue; }
      const attrs = parseAttrs(m[2]);
      htmlReconstructed = true;
      if (selfClosing) {
        const el = doc.createElement(mapped);
        applyAttrs(el, attrs);
        if (mapped === 'a') {
          /* void anchors unused */
        } else out.push(el);
        i = after;
        continue;
      }
      const close = findClose(text, name, after);
      const inner = close ? text.slice(after, close.start) : text.slice(after);
      const el = doc.createElement(mapped);
      applyAttrs(el, attrs);
      if (mapped === 'a') {
        const url = attrs.href;
        if (/^(https?:|mailto:)/i.test(url)) {
          el.href = url; el.target = '_blank'; el.rel = 'noopener noreferrer';
          el.append(...htmlNodes(doc, inner, depth + 1));
          out.push(el);
        } else out.push(...htmlNodes(doc, inner, depth + 1));
      } else {
        el.append(...htmlNodes(doc, inner, depth + 1));
        out.push(el);
      }
      i = close ? close.end : text.length;
    }
    return out;
  }

  function splitFences(text) {
    const parts = [];
    const lines = String(text).split('\n');
    let i = 0;
    let buf = [];
    const flush = () => { if (buf.length) { parts.push({ code: false, text: buf.join('\n') }); buf = []; } };
    while (i < lines.length) {
      if (/^\s*```/.test(lines[i])) {
        flush();
        const block = [lines[i++]];
        while (i < lines.length && !/^\s*```\s*$/.test(lines[i])) block.push(lines[i++]);
        if (i < lines.length) block.push(lines[i++]);
        parts.push({ code: true, text: block.join('\n') });
      } else buf.push(lines[i++]);
    }
    flush();
    return parts;
  }

  function extractStyleTags(text) {
    const css = [];
    const visible = String(text).replace(/<style\b[^>]*>([\s\S]*?)<\/style>/gi, (_, body) => {
      css.push(body);
      return '\n';
    });
    return { visible, css };
  }

  function isCssishLine(line) {
    const t = line.trim();
    if (!t) return false;
    if (t === '{' || t === '}') return true;
    if (/^@(?:media|supports)\b/i.test(t)) return true;
    if (/^[.#][\w-]*\b/.test(t) && /[{:]/.test(t)) return true;
    if (/^[a-zA-Z][\w-]*\s*\{/.test(t)) return true;
    if (/^[a-z-]+\s*:\s*[^;{}]+;?\s*$/.test(t)) return true;
    return false;
  }

  function extractLooseCss(text) {
    const lines = String(text).split('\n');
    const css = [];
    const kept = [];
    let i = 0;
    while (i < lines.length) {
      if (!isCssishLine(lines[i])) { kept.push(lines[i++]); continue; }
      const start = i;
      const block = [];
      while (i < lines.length && (isCssishLine(lines[i]) || /^\s*$/.test(lines[i]))) {
        block.push(lines[i++]);
        if ((block.join('\n').match(/{/g) || []).length
            && (block.join('\n').match(/{/g) || []).length === (block.join('\n').match(/}/g) || []).length
            && block.join('\n').includes('{')) break;
      }
      const joined = block.join('\n');
      const unclosed = (joined.match(/{/g) || []).length > (joined.match(/}/g) || []).length;
      if (unclosed && i >= lines.length) {
        kept.push(...block);
        break;
      }
      if (/[{]/.test(joined) && /:\s*[^;{}]+/.test(joined)) {
        while (kept.length && /^\s*$/.test(kept[kept.length - 1])) kept.pop();
        if (kept.length && /^\s*CSS:\s*$/i.test(kept[kept.length - 1])) kept.pop();
        css.push(joined);
        if (i < lines.length && /^\s*$/.test(lines[i])) i++;
      } else {
        kept.push(lines[start]);
        i = start + 1;
      }
    }
    return { visible: kept.join('\n'), css };
  }

  function prepareChatMarkup(text) {
    const css = [];
    const rebuilt = splitFences(text).map((part) => {
      if (part.code) return part.text;
      const styled = extractStyleTags(part.text);
      css.push(...styled.css);
      const loose = extractLooseCss(styled.visible);
      css.push(...loose.css);
      return loose.visible;
    });
    return { visible: rebuilt.join('\n'), css };
  }

  function mathNodes(doc, source) {
    if (!/\\(?:times\b|text(?:bf)?\s*\{)/.test(source)) return null;
    function parse(start, nested) {
      const out = [];
      let buffer = '';
      let i = start;
      const flush = () => { if (buffer) { out.push(plainText(doc, buffer)); buffer = ''; } };
      while (i < source.length) {
        if (source[i] === '}' && nested) { flush(); return { nodes: out, next: i + 1 }; }
        if (source[i] === '{' || source[i] === '}') return null;
        if (source[i] !== '\\') { buffer += source[i++]; continue; }
        if (source.startsWith('\\times', i) && !/[A-Za-z]/.test(source[i + 6] || '')) {
          flush(); out.push(doc.createTextNode('×')); i += 6; continue;
        }
        const command = source.slice(i).match(/^\\(textbf|text)\s*\{/);
        if (!command) return null;
        flush();
        const child = parse(i + command[0].length, true);
        if (!child) return null;
        if (command[1] === 'textbf') {
          const strong = doc.createElement('strong');
          strong.append(...child.nodes);
          out.push(strong);
        } else out.push(...child.nodes);
        i = child.next;
      }
      if (nested) return null;
      flush();
      return { nodes: out, next: i };
    }
    const parsed = parse(0, false);
    return parsed && parsed.next === source.length ? parsed.nodes : null;
  }

  // Issue #898 / DET-PAP-307: displayed mathematics (`$$ … $$`) as legible
  // text — symbols, bold and upright text, fractions, roots, super- and
  // subscripts, aligned rows — built only from text nodes and a few fixed
  // elements. Anything outside this subset returns null, and the caller shows
  // the formula's own source in a contained block instead: never lost, never run.
  const TEX_SYMBOLS = {
    times: '×', cdot: '·', pm: '±', mp: '∓', div: '÷', le: '≤', leq: '≤', ge: '≥', geq: '≥',
    ne: '≠', neq: '≠', approx: '≈', equiv: '≡', sim: '∼', propto: '∝', to: '→', rightarrow: '→',
    leftarrow: '←', Rightarrow: '⇒', Leftarrow: '⇐', leftrightarrow: '↔', infty: '∞', sum: '∑',
    prod: '∏', int: '∫', partial: '∂', nabla: '∇', ldots: '…', cdots: '⋯', dots: '…', circ: '∘',
    degree: '°', prime: '′', percent: '%', in: '∈', notin: '∉', subset: '⊂', subseteq: '⊆',
    cup: '∪', cap: '∩', forall: '∀', exists: '∃', neg: '¬', land: '∧', lor: '∨', mid: '∣',
    alpha: 'α', beta: 'β', gamma: 'γ', delta: 'δ', epsilon: 'ε', varepsilon: 'ε', zeta: 'ζ',
    eta: 'η', theta: 'θ', iota: 'ι', kappa: 'κ', lambda: 'λ', mu: 'μ', nu: 'ν', xi: 'ξ', pi: 'π',
    rho: 'ρ', sigma: 'σ', tau: 'τ', upsilon: 'υ', phi: 'φ', varphi: 'φ', chi: 'χ', psi: 'ψ',
    omega: 'ω', Gamma: 'Γ', Delta: 'Δ', Theta: 'Θ', Lambda: 'Λ', Xi: 'Ξ', Pi: 'Π', Sigma: 'Σ',
    Phi: 'Φ', Psi: 'Ψ', Omega: 'Ω',
  };
  const TEX_SPACES = { ',': '\u2009', ';': ' ', ':': ' ', ' ': ' ', '!': '', quad: '\u2003', qquad: '\u2003\u2003' };
  const TEX_LITERAL = { '%': '%', '$': '$', '&': '&', '#': '#', '_': '_', '{': '{', '}': '}' };
  const TEX_TEXT = { text: 'text', textrm: 'text', mathrm: 'text', operatorname: 'text', mathbf: 'strong', textbf: 'strong', boldsymbol: 'strong', textit: 'em', mathit: 'em' };
  function displayMathNodes(doc, source) {
    let i = 0;
    let steps = 0;
    let inText = 0; // inside \text{…}: `&` is an ampersand, not alignment
    let depth = 0;
    function group() {
      if (source[i] !== '{' || depth >= 64) return null; // deeper nesting falls back to source
      i++;
      depth++;
      const nodes = parse(true);
      depth--;
      return nodes;
    }
    function argument() {
      while (source[i] === ' ') i++;
      if (source[i] === '{') return group();
      if (i < source.length && !/[\\}]/.test(source[i])) return [doc.createTextNode(source[i++])];
      if (source[i] === '\\') { const one = command(); return one; }
      return null;
    }
    function wrap(tag, nodes, className) {
      const node = doc.createElement(tag);
      if (className) node.setAttribute('class', className);
      node.append(...nodes);
      return node;
    }
    function command() {
      const name = (source.slice(i + 1).match(/^([A-Za-z]+|[^A-Za-z])/) || [])[1];
      if (!name) return null;
      i += 1 + name.length;
      if (name === '\\') return [doc.createElement('br')];
      if (Object.prototype.hasOwnProperty.call(TEX_LITERAL, name)) return [doc.createTextNode(TEX_LITERAL[name])];
      if (Object.prototype.hasOwnProperty.call(TEX_SPACES, name)) return [doc.createTextNode(TEX_SPACES[name])];
      if (Object.prototype.hasOwnProperty.call(TEX_SYMBOLS, name)) return [doc.createTextNode(TEX_SYMBOLS[name])];
      if (name === 'left' || name === 'right' || name === 'big' || name === 'Big' || name === 'bigl' || name === 'bigr') {
        while (source[i] === ' ') i++;
        if (source[i] === '.') { i++; return []; }
        if (source[i] === '\\') { const next = source.slice(i + 1).match(/^(\{|\}|\||langle|rangle|lbrace|rbrace|vert)/); if (!next) return null; i += 1 + next[1].length; return [doc.createTextNode({ '{': '{', '}': '}', '|': '‖', langle: '⟨', rangle: '⟩', lbrace: '{', rbrace: '}', vert: '|' }[next[1]])]; }
        return i < source.length ? [doc.createTextNode(source[i++])] : null;
      }
      if (name === 'begin' || name === 'end') {
        const env = source.slice(i).match(/^\{([a-z*]+)\}/);
        if (!env || !/^(aligned|align\*?|gathered|split|array|cases|matrix|pmatrix|bmatrix)$/.test(env[1])) return null;
        i += env[0].length;
        if (name === 'begin' && env[1] === 'array') { const spec = source.slice(i).match(/^\{[lcr|]+\}/); if (spec) i += spec[0].length; }
        return [];
      }
      if (Object.prototype.hasOwnProperty.call(TEX_TEXT, name)) {
        inText++;
        const inner = group();
        inText--;
        if (!inner) return null;
        return TEX_TEXT[name] === 'text' ? inner : [wrap(TEX_TEXT[name], inner)];
      }
      if (name === 'frac' || name === 'dfrac' || name === 'tfrac') {
        const top = argument();
        const bottom = top && argument();
        if (!bottom) return null;
        return [wrap('span', [wrap('span', top), doc.createTextNode('/'), wrap('span', bottom)], 'math__frac')];
      }
      if (name === 'sqrt') {
        const inner = argument();
        return inner ? [doc.createTextNode('√('), ...inner, doc.createTextNode(')')] : null;
      }
      return null;
    }
    function parse(nested) {
      const out = [];
      let buffer = '';
      const flush = () => { if (buffer) { out.push(doc.createTextNode(buffer.replace(/\s+/g, ' '))); buffer = ''; } };
      while (i < source.length) {
        if (++steps > 20000) return null; // bounded: pathological input falls back
        const c = source[i];
        if (c === '}') { if (!nested) return null; flush(); i++; return out; }
        if (c === '{') { flush(); const inner = group(); if (!inner) return null; out.push(...inner); continue; }
        if (c === '&') { buffer += inText ? '&' : ' '; i++; continue; }
        if (c === '^' || c === '_') {
          flush(); i++;
          const inner = argument();
          if (!inner) return null;
          out.push(wrap(c === '^' ? 'sup' : 'sub', inner));
          continue;
        }
        if (c === '\\') { flush(); const nodes = command(); if (!nodes) return null; out.push(...nodes); continue; }
        buffer += c === '\n' ? ' ' : c;
        i++;
      }
      if (nested) return null;
      flush();
      return out;
    }
    const nodes = parse(false);
    if (!nodes || i < source.length) return null;
    // One space between words, also where a \text{ } group meets the formula.
    let spaced = true;
    (function squeeze(list) {
      for (const node of list) {
        if (node.nodeType === 3) {
          if (spaced) node.data = node.data.replace(/^ +/, '');
          if (node.data) spaced = node.data.endsWith(' ');
        } else if (node.childNodes) squeeze(Array.from(node.childNodes));
      }
    })(nodes);
    return nodes;
  }

  // Issue #898: an aligned formula (rows split by `\\`, columns by `&` at
  // brace depth 0, `\hline` rules, `\\[8pt]` spacing) becomes rows and cells,
  // so labels and amounts stay side by side as written. Null when it is not one.
  function alignedRows(source) {
    let body = source.trim().replace(/^\\begin\{(aligned|align\*?|split|gathered|array)\}(\{[lcr|]+\})?/, '').replace(/\\end\{(aligned|align\*?|split|gathered|array)\}$/, '');
    const rows = [];
    let cell = '', cells = [], depth = 0, ruleBefore = false;
    const endRow = () => { cells.push(cell); if (cells.some(part => part.trim())) rows.push({ cells, ruleBefore }); cells = []; cell = ''; };
    for (let i = 0; i < body.length; i++) {
      const c = body[i];
      if (c === '\\' && body[i + 1] === '\\') {
        endRow(); ruleBefore = false; i++;
        const spacing = body.slice(i + 1).match(/^\[[^\]]*\]/);
        if (spacing) i += spacing[0].length;
        continue;
      }
      if (c === '\\' && /^\\hline\b/.test(body.slice(i))) {
        if (!cell.trim() && cells.length === 0) { ruleBefore = true; i += 5; continue; }
      }
      if (c === '\\') { cell += c + (body[i + 1] || ''); i++; continue; }
      if (c === '{') depth++;
      if (c === '}') depth--;
      if (c === '&' && depth === 0) { cells.push(cell); cell = ''; continue; }
      cell += c;
    }
    if (cell.trim() || cells.length) endRow();
    return rows.length > 1 || rows.some(row => row.cells.length > 1) ? rows : null;
  }

  function displayMath(doc, source) {
    const rows = /\\\\|&/.test(source) ? alignedRows(source) : null;
    if (rows) {
      const parsed = rows.map(row => ({ ruleBefore: row.ruleBefore, cells: row.cells.map(cell => displayMathNodes(doc, cell.trim())) }));
      if (parsed.every(row => row.cells.every(Boolean))) {
        const table = doc.createElement('table');
        table.setAttribute('class', 'math math--display math--aligned');
        table.setAttribute('role', 'math');
        table.setAttribute('aria-label', source.trim());
        const body = doc.createElement('tbody');
        for (const row of parsed) {
          const tr = doc.createElement('tr');
          if (row.ruleBefore) tr.setAttribute('class', 'math__rule');
          for (const nodes of row.cells) {
            const td = doc.createElement('td');
            td.append(...nodes);
            tr.appendChild(td);
          }
          body.appendChild(tr);
        }
        table.appendChild(body);
        return table;
      }
    }
    const nodes = displayMathNodes(doc, source.trim());
    if (nodes) {
      const block = doc.createElement('div');
      block.setAttribute('class', 'math math--display');
      block.setAttribute('role', 'math');
      block.setAttribute('aria-label', source.trim());
      block.append(...nodes);
      return block;
    }
    const pre = doc.createElement('pre');
    pre.setAttribute('class', 'math math--source');
    const code = doc.createElement('code');
    code.textContent = '$$' + source + '$$';
    pre.appendChild(code);
    return pre;
  }

  function mdInline(doc, text) {
    if (!text) return [];
    let best = null;
    for (const p of MD_INLINE) {
      const m = p.re.exec(text);
      if (m && (!best || m.index < best.m.index)) best = { p, m };
    }
    const html = htmlAllowed ? HTML_TAG_RE.exec(text) : null;
    if (html && (!best || html.index < best.m.index)) {
      const before = html.index ? mdInline(doc, text.slice(0, html.index)) : [];
      const restStart = html.index;
      const nodes = htmlNodes(doc, text.slice(restStart));
      return before.concat(nodes);
    }
    if (!best) return [plainText(doc, text)];
    const { p, m } = best;
    const out = [];
    if (p.tag === 'math') {
      const nodes = mathNodes(doc, m[1]);
      if (!nodes) {
        return [
          ...(m.index ? mdInline(doc, text.slice(0, m.index)) : []),
          plainText(doc, m[0]),
          ...mdInline(doc, text.slice(m.index + m[0].length)),
        ];
      }
      best.mathNodes = nodes;
    }
    if (m.index > 0) out.push(plainText(doc, text.slice(0, m.index)));
    if (p.tag === 'a') {
      const url = m[2];
      const refMatch = internalLinkResolver ? PAPYRUS_REF_RE.exec(url) : null;
      if (/^(https?:|mailto:)/i.test(url)) {         // block javascript:/data:/etc. URLs
        const a = doc.createElement('a');
        a.href = url; a.target = '_blank'; a.rel = 'noopener noreferrer';
        a.append(...mdInline(doc, m[1]));
        out.push(a);
      } else if (refMatch) {
        const resolved = internalLinkResolver({
          kind: refMatch[1] === 'folder' ? 'folder' : 'document',
          id: refMatch[2],
          label: decodeEntities(m[1]),
          url,
        });
        if (resolved && resolved.nodeType === 1) out.push(resolved);
        else out.push(...mdInline(doc, m[1]));
      } else {
        out.push(...mdInline(doc, m[1]));            // unsafe URL: keep the label, drop the link
      }
    } else if (p.tag === 'br') {
      out.push(doc.createElement('br'));
    } else if (p.tag === 'math') {
      const node = doc.createElement('span');
      node.setAttribute('class', 'math');
      node.append(...best.mathNodes);
      out.push(node);
    } else if (p.tag === 'small') {
      const node = doc.createElement('small');
      node.append(...mdInline(doc, m[1]));
      out.push(node);
    } else if (p.raw) {
      const node = doc.createElement(p.tag);
      node.textContent = m[1];
      out.push(node);
    } else {
      const node = doc.createElement(p.tag);
      node.append(...mdInline(doc, m[1]));           // recurse so **`x`** nests
      out.push(node);
    }
    out.push(...mdInline(doc, text.slice(m.index + m[0].length)));
    return out;
  }

  const MD_ITEM = /^(\s*)([-*+\u2013\u2022]|\d+[.)])\s+(.*)$/;
  function mdList(doc, lines, start) {
    const first = lines[start].match(MD_ITEM);
    const baseIndent = first[1].length;
    const list = doc.createElement(/\d/.test(first[2]) ? 'ol' : 'ul');
    // Issue #898: a numbered section that resumes after a formula, table or
    // paragraph keeps its own number instead of starting again at 1.
    const number = /\d/.test(first[2]) ? Number.parseInt(first[2], 10) : 1;
    if (number !== 1 && Number.isSafeInteger(number)) list.setAttribute('start', String(number));
    let i = start;
    while (i < lines.length) {
      const m = lines[i].match(MD_ITEM);
      if (!m) {
        if (/^\s*$/.test(lines[i])) break;            // blank line ends the list
        if (list.lastElementChild) {                  // lazy continuation of the item
          list.lastElementChild.appendChild(doc.createElement('br'));
          list.lastElementChild.append(...mdInline(doc, lines[i].trim()));
          i++; continue;
        }
        break;
      }
      const indent = m[1].length;
      if (indent < baseIndent) break;                 // dedent: belongs to the parent list
      if (indent > baseIndent) {                       // deeper indent: nested list
        const [child, next] = mdList(doc, lines, i);
        (list.lastElementChild || list.appendChild(doc.createElement('li'))).appendChild(child);
        i = next; continue;
      }
      const li = doc.createElement('li');
      li.append(...mdInline(doc, m[3]));
      list.appendChild(li);
      i++;
    }
    return [list, i];
  }

  // REQ-PAP-183 / DET-PAP-167: split only on structural pipes. A pipe escaped
  // with a backslash or held inside an inline-code span belongs to the cell.
  // Empty edge cells created by optional outer pipes are structural, not data.
  function splitTableRow(line) {
    const cells = [''];
    let inCode = false;
    let hasPipe = false;
    for (let i = 0; i < line.length; i++) {
      const ch = line[i];
      if (ch === '\\' && line[i + 1] === '|') {
        cells[cells.length - 1] += '|';
        i++;
        continue;
      }
      if (ch === '`') {
        inCode = !inCode;
        cells[cells.length - 1] += ch;
        continue;
      }
      if (ch === '|' && !inCode) {
        hasPipe = true;
        cells.push('');
        continue;
      }
      cells[cells.length - 1] += ch;
    }
    if (!hasPipe) return null;
    if (cells[0].trim() === '') cells.shift();
    if (cells.length && cells[cells.length - 1].trim() === '') cells.pop();
    return cells.map(cell => cell.trim());
  }

  function tableSpec(lines, start) {
    if (start + 1 >= lines.length) return null;
    const header = splitTableRow(lines[start]);
    const delimiter = splitTableRow(lines[start + 1]);
    if (!header || !delimiter || header.length === 0 || delimiter.length !== header.length) return null;
    if (header.length > 1 && header.slice(1).every(cell => cell === '')) return null;
    if (!delimiter.every(cell => /^:?-+:?$/.test(cell))) return null;
    const alignments = delimiter.map(cell => cell.startsWith(':') && cell.endsWith(':')
      ? 'center' : cell.endsWith(':') ? 'right' : 'left');
    const rows = [];
    let i = start + 2;
    while (i < lines.length && !/^\s*$/.test(lines[i]) && !MD_BLOCK_START.test(lines[i])) {
      const row = splitTableRow(lines[i]);
      if (!row) break;
      rows.push(row.slice(0, header.length));
      while (rows[rows.length - 1].length < header.length) rows[rows.length - 1].push('');
      i++;
    }
    return { header, alignments, rows, next: i };
  }

  function mdTable(doc, spec) {
    const table = doc.createElement('table');
    const thead = doc.createElement('thead');
    const headerRow = doc.createElement('tr');
    spec.header.forEach((text, column) => {
      const cell = doc.createElement('th');
      cell.setAttribute('data-align', spec.alignments[column]);
      cell.append(...mdInline(doc, text));
      headerRow.appendChild(cell);
    });
    thead.appendChild(headerRow);
    table.appendChild(thead);
    const tbody = doc.createElement('tbody');
    spec.rows.forEach(row => {
      const tr = doc.createElement('tr');
      row.forEach((text, column) => {
        const cell = doc.createElement('td');
        cell.setAttribute('data-align', spec.alignments[column]);
        cell.append(...mdInline(doc, text));
        tr.appendChild(cell);
      });
      tbody.appendChild(tr);
    });
    table.appendChild(tbody);
    return table;
  }

  // Three or more box-drawing characters in a line (U+2500–U+257F).
  const BOX_DRAWING = /[\u2500-\u257F]{3,}|[\u2502\u2503\u2551].*[\u2502\u2503\u2551]/;
  const MD_BLOCK_START = /^(\s*```|#{1,6}\s+|\s*>\s?|\s*([-*+\u2013\u2022]|\d+[.)])\s+|\s*\$\$)/;
  function renderMarkdownBody(doc, text) {
    const frag = doc.createDocumentFragment();
    const lines = String(text).replace(/\r\n?/g, '\n').split('\n');
    let i = 0;
    while (i < lines.length) {
      const line = lines[i];
      const fence = line.match(/^\s*```(.*)$/);
      if (fence) {
        i++;
        const code = [];
        while (i < lines.length && !/^\s*```\s*$/.test(lines[i])) code.push(lines[i++]);
        i++; // consume the closing fence (if it arrived)
        const pre = doc.createElement('pre');
        const c = doc.createElement('code');
        c.textContent = code.join('\n');
        pre.appendChild(c);
        frag.appendChild(pre);
        continue;
      }
      if (/^\s*$/.test(line)) { i++; continue; }
      // Issue #898: `$$ … $$` on one line or across lines is one displayed formula.
      const display = line.match(/^\s*\$\$(.*)$/);
      if (display) {
        const rest = [display[1], ...lines.slice(i + 1)].join('\n');
        const close = rest.indexOf('$$');
        if (close >= 0 && /^\s*$/.test(rest.slice(close + 2).split('\n')[0])) {
          frag.appendChild(displayMath(doc, rest.slice(0, close)));
          i += rest.slice(0, close + 2).split('\n').length;
          continue;
        }
      }
      const h = line.match(/^(#{1,6})\s+(.*)$/);
      if (h) {
        const el = doc.createElement('h' + h[1].length);
        el.append(...mdInline(doc, h[2].trim()));
        frag.appendChild(el);
        i++; continue;
      }
      if (/^\s*([-*_])(\s*\1){2,}\s*$/.test(line)) { frag.appendChild(doc.createElement('hr')); i++; continue; }
      if (/^\s*>\s?/.test(line)) {
        const quote = [];
        while (i < lines.length && /^\s*>\s?/.test(lines[i])) quote.push(lines[i++].replace(/^\s*>\s?/, ''));
        const bq = doc.createElement('blockquote');
        bq.appendChild(renderMarkdownBody(doc, quote.join('\n')));
        frag.appendChild(bq);
        continue;
      }
      const table = tableSpec(lines, i);
      if (table) {
        frag.appendChild(mdTable(doc, table));
        i = table.next;
        continue;
      }
      if (MD_ITEM.test(line)) {
        const [list, next] = mdList(doc, lines, i);
        frag.appendChild(list);
        i = next; continue;
      }
      // Issue #898: an unfenced block drawn with box characters — a box
      // table with continuation rows, a timeline over a rule — is already a
      // layout. It is shown exactly as written in a contained block, so
      // columns and row associations survive; nothing is re-flowed or guessed.
      {
        const block = [];
        while (i < lines.length && !/^\s*$/.test(lines[i]) && !/^\s*```/.test(lines[i])) block.push(lines[i++]);
        if (block.some(row => BOX_DRAWING.test(row)) && !block.some(row => /^\s*\|.*\|\s*$/.test(row) && /-{3,}/.test(row))) {
          const pre = doc.createElement('pre');
          pre.setAttribute('class', 'preformatted');
          const code = doc.createElement('code');
          code.textContent = decodeEntities(block.join('\n'));
          pre.appendChild(code);
          frag.appendChild(pre);
          continue;
        }
        i -= block.length;
      }
      // The first line always belongs to the paragraph (an unfinished `$$`
      // while streaming is ordinary text), so the loop always advances.
      const para = [lines[i++]];
      while (i < lines.length && !/^\s*$/.test(lines[i]) && !MD_BLOCK_START.test(lines[i]) && !tableSpec(lines, i)) para.push(lines[i++]);
      const joined = para.map((part) => (/\\$/.test(part) ? part.slice(0, -1) : part)).join('\n');
      if (HTML_TAG_RE.test(joined)) {
        const nodes = mdInline(doc, joined);
        const block = nodes.some((n) => n.nodeType === 1 && /^(DIV|H[1-6]|TABLE|UL|OL|PRE|BLOCKQUOTE)$/.test(n.tagName));
        if (block) nodes.forEach((n) => frag.appendChild(n));
        else {
          const p = doc.createElement('p');
          p.append(...nodes);
          frag.appendChild(p);
        }
      } else {
        const p = doc.createElement('p');
        para.forEach((part, idx) => {
          const hardBreak = /\\$/.test(part);
          p.append(...mdInline(doc, hardBreak ? part.slice(0, -1) : part));
          if (idx < para.length - 1) p.appendChild(doc.createElement('br'));
        });
        frag.appendChild(p);
      }
    }
    return frag;
  }

  function renderMarkdown(doc, text, options = null) {
    htmlReconstructed = false;
    const previousResolver = internalLinkResolver;
    internalLinkResolver = options && typeof options.resolveInternalLink === 'function'
      ? options.resolveInternalLink
      : null;
    try {
      const prepared = prepareChatMarkup(String(text).replace(/\r\n?/g, '\n'));
      const frag = renderMarkdownBody(doc, prepared.visible);
      if (!prepared.css.length && !htmlReconstructed) return frag;
      return wrapScoped(doc, frag, prepared.css.join('\n'));
    } finally {
      internalLinkResolver = previousResolver;
    }
  }

  // REQ-PAP-358 / UT-PAP-656: hints have Markdown formatting, never authored HTML/CSS authority.
  function renderSummary(doc, text) {
    const previous = htmlAllowed;
    const previousResolver = internalLinkResolver;
    htmlAllowed = false;
    internalLinkResolver = null;
    try { return renderMarkdownBody(doc, String(text).replace(/\r\n?/g, '\n')); }
    finally { htmlAllowed = previous; internalLinkResolver = previousResolver; }
  }
  function summaryNodeText(node) {
    if (node.nodeType === 3) return node.textContent ?? node.data ?? '';
    const block = ['P','LI','UL','OL','BLOCKQUOTE','PRE','H1','H2','H3','H4','H5','H6','TR','TD','TH'].includes(node.tagName);
    const value = Array.from(node.childNodes || []).map(summaryNodeText).join('');
    return block ? value + ' ' : value;
  }
  function summaryPlainText(doc, text) {
    return summaryNodeText(renderSummary(doc, text)).replace(/\s+/g, ' ').trim();
  }
  // REQ-PAP-358 / UT-PAP-656: a named owner's supporting gist has no second
  // title. Project safe parsed blocks; never infer a title from plain prose.
  function summarySupportingText(doc, text) {
    const blocks = Array.from(renderSummary(doc, text).childNodes || []);
    const first = blocks.findIndex(block => summaryNodeText(block).trim());
    if (first >= 0) {
      const block = blocks[first], children = Array.from(block.childNodes || []).filter(child => summaryNodeText(child).trim());
      const title = /^H[1-6]$/.test(block.tagName) || block.tagName === 'P' && children.length === 1 && children[0].tagName === 'STRONG';
      if (title && blocks.slice(first + 1).some(block => summaryNodeText(block).trim())) blocks.splice(first, 1);
    }
    return blocks.map(summaryNodeText).join('').replace(/\s+/g, ' ').trim();
  }
  // Issue #2179: safe composer HTML paste sanitizer & rich-DOM Markdown serializer.
  const COMPOSER_TAGS = {
    h1: 'h1', h2: 'h2', h3: 'h3', h4: 'h4', h5: 'h5', h6: 'h6',
    p: 'p', div: 'div', br: 'br', hr: 'hr',
    ul: 'ul', ol: 'ol', li: 'li', blockquote: 'blockquote',
    pre: 'pre', code: 'code', strong: 'strong', b: 'strong',
    em: 'em', i: 'em', del: 'del', s: 'del', strike: 'del',
    small: 'small', table: 'table', thead: 'thead', tbody: 'tbody',
    tr: 'tr', th: 'th', td: 'td', a: 'a', span: 'span',
  };
  const COMPOSER_VOID = new Set([
    'br', 'hr', 'img', 'input', 'link', 'meta', 'col', 'colgroup',
    'source', 'track', 'wbr', 'area', 'base', 'param',
  ]);
  const COMPOSER_DROP_SUBTREE = new Set([
    'head', 'title', 'style', 'script', 'noscript', 'template', 'svg',
    'iframe', 'object', 'embed', 'textarea', 'select', 'option', 'button',
    'video', 'audio', 'canvas',
  ]);
  const COMPOSER_STRUCTURAL = new Set(['#root', 'ul', 'ol', 'table', 'thead', 'tbody', 'tr']);
  const COMPOSER_BLOCK_WRAPPERS = new Set(['div', 'p', 'li', 'blockquote', 'pre', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6']);
  const COMPOSER_BLOCK_DESCENDANTS = new Set(['div', 'p', 'ul', 'ol', 'li', 'blockquote', 'pre', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'table', 'hr']);

  function hasComposerBlockDescendant(node) {
    for (const child of Array.from((node && node.childNodes) || [])) {
      if (child.nodeType === 1) {
        const tag = String(child.tagName || '').toLowerCase();
        if (COMPOSER_BLOCK_DESCENDANTS.has(tag) || hasComposerBlockDescendant(child)) return true;
      }
    }
    return false;
  }

  function removeComposerChild(parent, node) {
    if (typeof parent.removeChild === 'function') parent.removeChild(node);
    else if (Array.isArray(parent.childNodes)) {
      const idx = parent.childNodes.indexOf(node);
      if (idx !== -1) parent.childNodes.splice(idx, 1);
    }
  }

  function normalizeComposerNewlines(text) {
    return String(text == null ? '' : text).replace(/\r\n?|\u2028|\u2029/g, '\n');
  }

  function composerAttr(node, name) {
    if (!node) return '';
    if (typeof node.getAttribute === 'function') return node.getAttribute(name) || '';
    return (node.attributes && node.attributes[name]) || '';
  }

  function composerNodeText(node) {
    if (!node) return '';
    if (node.nodeType === 3) return node.nodeValue ?? node.data ?? '';
    return Array.from(node.childNodes || []).map(composerNodeText).join('');
  }

  function isOnlySentinelBr(node) {
    const kids = Array.from((node && node.childNodes) || []);
    return kids.length === 1 && kids[0].nodeType === 1 && String(kids[0].tagName || '').toLowerCase() === 'br';
  }

  function composerPlainTextOf(node, isMention) {
    if (!node) return '';
    let out = '';
    let prevEmptyBlock = false;
    const kids = Array.from(node.childNodes || []);
    for (let idx = 0; idx < kids.length; idx++) {
      const child = kids[idx];
      if (isMention && isMention(child)) {
        out += child.textContent ?? composerNodeText(child);
        prevEmptyBlock = false;
      } else if (child.nodeType === 3) {
        out += normalizeComposerNewlines(child.nodeValue ?? child.data ?? '');
        prevEmptyBlock = false;
      } else if (child.nodeType === 1) {
        const tag = String(child.tagName || '').toLowerCase();
        if (tag === 'br') {
          const isTrailingSentinel = idx === kids.length - 1
            && COMPOSER_BLOCK_WRAPPERS.has(String(node.tagName || '').toLowerCase())
            && out !== '';
          if (!isTrailingSentinel) out += '\n';
        } else if (tag === 'hr') {
          if (out && (!out.endsWith('\n') || prevEmptyBlock)) out += '\n';
          prevEmptyBlock = false;
        } else if (COMPOSER_BLOCK_WRAPPERS.has(tag) || tag === 'tr') {
          if (out && (!out.endsWith('\n') || prevEmptyBlock)) out += '\n';
          if (isOnlySentinelBr(child)) {
            prevEmptyBlock = true;
          } else {
            out += composerPlainTextOf(child, isMention);
            prevEmptyBlock = false;
          }
        } else {
          if ((tag === 'ul' || tag === 'ol' || tag === 'table') && out && (!out.endsWith('\n') || prevEmptyBlock)) {
            out += '\n';
          }
          out += composerPlainTextOf(child, isMention);
          prevEmptyBlock = false;
        }
      }
    }
    return out;
  }

  function wrapMarkdownInline(inner, marker) {
    if (!inner || !/\S/.test(inner)) return inner || '';
    const lead = inner.match(/^\s*/)[0];
    const trail = inner.match(/\s*$/)[0];
    const core = inner.slice(lead.length, inner.length - trail.length);
    return lead + marker + core + marker + trail;
  }

  function serializeTableNode(tableNode, isMention) {
    const rows = [];
    const collectRows = (el) => {
      for (const child of Array.from((el && el.childNodes) || [])) {
        if (child.nodeType !== 1) continue;
        const tag = String(child.tagName || '').toLowerCase();
        if (tag === 'tr') {
          const cells = [];
          for (const cell of Array.from(child.childNodes || [])) {
            if (cell.nodeType !== 1) continue;
            const ctag = String(cell.tagName || '').toLowerCase();
            if (ctag === 'th' || ctag === 'td') {
              const cellText = serializeComposerChildren(cell, { isMention, listDepth: 0, inPre: false, inlineOnly: true })
                .replace(/\n+/g, ' ')
                .replace(/\|/g, '\\|')
                .trim();
              cells.push(cellText);
            }
          }
          if (cells.length) rows.push(cells);
        } else if (tag === 'thead' || tag === 'tbody' || tag === 'tfoot') {
          collectRows(child);
        }
      }
    };
    collectRows(tableNode);
    if (!rows.length) return '';
    const cols = rows.reduce((max, r) => Math.max(max, r.length), 0);
    if (!cols) return '';
    const padRow = (r) => {
      const padded = r.slice(0, cols);
      while (padded.length < cols) padded.push('');
      return '| ' + padded.join(' | ') + ' |';
    };
    const header = padRow(rows[0]);
    const sep = '| ' + Array.from({ length: cols }, () => '---').join(' | ') + ' |';
    const body = rows.slice(1).map(padRow);
    return [header, sep, ...body].join('\n');
  }

  function serializeListNode(listNode, isMention, listDepth) {
    const ordered = String(listNode.tagName || '').toLowerCase() === 'ol';
    const rawStart = Number.parseInt(composerAttr(listNode, 'start'), 10);
    let num = Number.isSafeInteger(rawStart) && rawStart >= 1 ? rawStart : 1;
    const lines = [];
    const indent = '  '.repeat(listDepth);
    for (const child of Array.from((listNode && listNode.childNodes) || [])) {
      if (child.nodeType !== 1) continue;
      const tag = String(child.tagName || '').toLowerCase();
      if (tag === 'ul' || tag === 'ol') {
        const nested = serializeListNode(child, isMention, listDepth + 1);
        if (nested) lines.push(nested);
        continue;
      }
      if (tag !== 'li') continue;
      const inlineNodes = [];
      const nestedLists = [];
      for (const liChild of Array.from(child.childNodes || [])) {
        if (liChild.nodeType === 1) {
          const ltag = String(liChild.tagName || '').toLowerCase();
          if (ltag === 'ul' || ltag === 'ol') {
            nestedLists.push(liChild);
            continue;
          }
        }
        inlineNodes.push(liChild);
      }
      const itemText = serializeComposerNodeList(inlineNodes, { isMention, listDepth, inPre: false, inlineOnly: false, ownerTag: 'li' })
        .replace(/^\n+|\n+$/g, '');
      if (!itemText && !nestedLists.length) continue;
      const marker = ordered ? (num++ + '. ') : '- ';
      const itemLines = itemText ? itemText.split('\n') : [''];
      lines.push(indent + marker + itemLines[0]);
      for (let k = 1; k < itemLines.length; k++) {
        lines.push(itemLines[k] ? indent + '  ' + itemLines[k] : '');
      }
      for (const nested of nestedLists) {
        const nestedOut = serializeListNode(nested, isMention, listDepth + 1);
        if (nestedOut) lines.push(nestedOut);
      }
    }
    return lines.join('\n');
  }

  function serializeComposerNodeList(nodes, ctx) {
    let out = '';
    let prevEmptyBlock = false;
    let prevParagraphBlock = false;
    const ensureLine = () => {
      if (out && (!out.endsWith('\n') || prevEmptyBlock)) out += '\n';
    };
    const ensureParaGap = () => {
      if (!out) return;
      if (prevParagraphBlock) {
        if (!out.endsWith('\n')) out += '\n\n';
        else if (!out.endsWith('\n\n')) out += '\n';
      } else {
        ensureLine();
      }
    };
    for (let idx = 0; idx < nodes.length; idx++) {
      const child = nodes[idx];
      if (!child) continue;
      if (ctx.isMention && ctx.isMention(child)) {
        out += child.textContent ?? composerNodeText(child);
        prevEmptyBlock = false;
        prevParagraphBlock = false;
        continue;
      }
      if (child.nodeType === 3) {
        out += normalizeComposerNewlines(child.nodeValue ?? child.data ?? '');
        prevEmptyBlock = false;
        prevParagraphBlock = false;
        continue;
      }
      if (child.nodeType !== 1) continue;
      const tag = String(child.tagName || '').toLowerCase();
      if (tag === 'br') {
        const isTrailingSentinel = idx === nodes.length - 1
          && COMPOSER_BLOCK_WRAPPERS.has(ctx.ownerTag || '')
          && out !== '';
        if (!isTrailingSentinel) out += '\n';
        prevParagraphBlock = false;
        continue;
      }
      if (ctx.inPre) {
        out += serializeComposerChildren(child, ctx);
        continue;
      }
      if (tag === 'hr') {
        ensureParaGap();
        out += '---';
        prevEmptyBlock = false;
        prevParagraphBlock = true;
        continue;
      }
      if (/^h[1-6]$/.test(tag)) {
        const text = serializeComposerChildren(child, { ...ctx, inlineOnly: true }).replace(/\n+/g, ' ').trim();
        if (text) {
          ensureParaGap();
          out += '#'.repeat(Number(tag[1])) + ' ' + text;
          prevEmptyBlock = false;
          prevParagraphBlock = true;
        }
        continue;
      }
      if (tag === 'pre') {
        const rawCode = normalizeComposerNewlines(composerNodeText(child)).replace(/\n$/, '');
        ensureParaGap();
        const fence = /```/.test(rawCode) ? '````' : '```';
        out += fence + '\n' + rawCode + '\n' + fence;
        prevEmptyBlock = false;
        prevParagraphBlock = true;
        continue;
      }
      if (tag === 'blockquote') {
        const inner = serializeComposerChildren(child, { ...ctx, ownerTag: 'blockquote' }).replace(/^\n+|\n+$/g, '');
        if (inner) {
          ensureParaGap();
          out += inner.split('\n').map((line) => (line ? '> ' + line : '>')).join('\n');
          prevEmptyBlock = false;
          prevParagraphBlock = true;
        }
        continue;
      }
      if (tag === 'ul' || tag === 'ol') {
        const listText = serializeListNode(child, ctx.isMention, ctx.listDepth);
        if (listText) {
          ensureParaGap();
          out += listText;
          prevEmptyBlock = false;
          prevParagraphBlock = true;
        }
        continue;
      }
      if (tag === 'table') {
        const tableText = serializeTableNode(child, ctx.isMention);
        if (tableText) {
          ensureParaGap();
          out += tableText;
          prevEmptyBlock = false;
          prevParagraphBlock = true;
        }
        continue;
      }
      if (tag === 'p') {
        if (isOnlySentinelBr(child)) {
          if (out) { ensureLine(); prevEmptyBlock = true; }
          prevParagraphBlock = true;
          continue;
        }
        const inner = serializeComposerChildren(child, { ...ctx, ownerTag: 'p' });
        if (inner) {
          ensureParaGap();
          out += inner;
          prevEmptyBlock = false;
          prevParagraphBlock = true;
        }
        continue;
      }
      if (tag === 'div') {
        if (isOnlySentinelBr(child)) {
          if (out) { ensureLine(); prevEmptyBlock = true; }
          prevParagraphBlock = false;
          continue;
        }
        ensureLine();
        const inner = serializeComposerChildren(child, { ...ctx, ownerTag: 'div' });
        out += inner;
        prevEmptyBlock = inner === '';
        prevParagraphBlock = false;
        continue;
      }
      if (tag === 'li') {
        ensureLine();
        out += serializeComposerChildren(child, { ...ctx, ownerTag: 'li' });
        prevEmptyBlock = false;
        prevParagraphBlock = false;
        continue;
      }
      if (tag === 'strong' || tag === 'b') {
        const inner = serializeComposerChildren(child, ctx);
        const style = composerAttr(child, 'style');
        if (tag === 'b' && /font-weight\s*:\s*(?:normal|400)\b/i.test(style)) out += inner;
        else out += wrapMarkdownInline(inner, '**');
        prevEmptyBlock = false;
        prevParagraphBlock = false;
        continue;
      }
      if (tag === 'em' || tag === 'i') {
        out += wrapMarkdownInline(serializeComposerChildren(child, ctx), '*');
        prevEmptyBlock = false;
        prevParagraphBlock = false;
        continue;
      }
      if (tag === 'del' || tag === 's' || tag === 'strike') {
        out += wrapMarkdownInline(serializeComposerChildren(child, ctx), '~~');
        prevEmptyBlock = false;
        prevParagraphBlock = false;
        continue;
      }
      if (tag === 'code') {
        const inner = normalizeComposerNewlines(composerNodeText(child));
        if (inner) {
          if (inner.includes('`')) {
            const padded = /^`|`$/.test(inner) ? ' ' + inner + ' ' : inner;
            out += '``' + padded + '``';
          } else {
            out += '`' + inner + '`';
          }
        }
        prevEmptyBlock = false;
        prevParagraphBlock = false;
        continue;
      }
      if (tag === 'a') {
        const href = composerAttr(child, 'href').trim();
        const label = serializeComposerChildren(child, ctx);
        if (/^(https?:|mailto:)/i.test(href) && label.trim()) {
          out += '[' + label + '](' + href + ')';
        } else {
          out += label;
        }
        prevEmptyBlock = false;
        prevParagraphBlock = false;
        continue;
      }
      if (tag === 'small') {
        const inner = serializeComposerChildren(child, ctx);
        if (inner) out += '<small>' + inner + '</small>';
        prevEmptyBlock = false;
        prevParagraphBlock = false;
        continue;
      }
      if (tag === 'span') {
        let inner = serializeComposerChildren(child, ctx);
        const style = composerAttr(child, 'style');
        if (/text-decoration(?:-line)?\s*:[^;]*line-through/i.test(style)) inner = wrapMarkdownInline(inner, '~~');
        if (/font-style\s*:\s*italic\b/i.test(style)) inner = wrapMarkdownInline(inner, '*');
        if (/font-weight\s*:\s*(?:bold|bolder|[6-9]00)\b/i.test(style)) inner = wrapMarkdownInline(inner, '**');
        out += inner;
        prevEmptyBlock = false;
        prevParagraphBlock = false;
        continue;
      }
      out += serializeComposerChildren(child, ctx);
      prevEmptyBlock = false;
      prevParagraphBlock = false;
    }
    return out;
  }

  function serializeComposerChildren(node, ctx) {
    return serializeComposerNodeList(Array.from((node && node.childNodes) || []), ctx);
  }

  function serializeComposerNode(node, options = null) {
    if (!node) return '';
    const isMention = options && typeof options.isMention === 'function' ? options.isMention : null;
    return serializeComposerChildren(node, {
      isMention,
      listDepth: 0,
      inPre: false,
      inlineOnly: false,
      ownerTag: '',
    });
  }

  function sanitizeComposerHtml(doc, html) {
    const frag = doc.createDocumentFragment();
    if (!html) return { fragment: frag, hasFormatting: false, plainText: '' };
    let source = String(html)
      .replace(/<!--[\s\S]*?-->/g, '')
      .replace(/<!doctype\b(?:"[^"]*"|'[^']*'|[^>"'])*>/gi, '')
      .replace(/<\?[\s\S]*?\?>/g, '');
    let stripped;
    do {
      stripped = source;
      source = source.replace(/<(head|title|style|script|noscript|template|svg|iframe|object|embed)\b[^>]*>[\s\S]*?<\/\1\s*>/gi, '');
    } while (source !== stripped);
    source = source.replace(/<(head|title|style|script|noscript|template|svg|iframe|object|embed)\b[^>]*>[\s\S]*$/gi, '');
    const bodyMatch = /<body\b[^>]*>([\s\S]*?)(?:<\/body\s*>|$)/i.exec(source);
    if (bodyMatch) {
      source = bodyMatch[1]
        .replace(/^[ \t]*\r?\n[ \t\r\n]*/, '')
        .replace(/[ \t\r\n]*\r?\n[ \t]*$/, '');
    }

    const stack = [{ tag: '#root', el: frag, depth: 0, inPre: false, dropSubtree: false }];
    const currentParent = () => {
      for (let i = stack.length - 1; i >= 0; i--) {
        if (stack[i].dropSubtree) return null;
        if (stack[i].el) return stack[i].el;
      }
      return frag;
    };
    const isInPre = () => stack.some((frame) => frame.inPre);
    const isDropped = () => stack.some((frame) => frame.dropSubtree);
    let semanticCount = 0;
    let blockCount = 0;

    const appendText = (rawChunk) => {
      if (!rawChunk || isDropped()) return;
      const parent = currentParent();
      if (!parent) return;
      let text = decodeEntities(rawChunk).replace(/\r\n?/g, '\n');
      if (!isInPre()) {
        const parentTag = String(parent.tagName || '#root').toLowerCase();
        const prevChild = parent.childNodes && parent.childNodes[parent.childNodes.length - 1];
        const prevTag = prevChild && prevChild.nodeType === 1 ? String(prevChild.tagName || '').toLowerCase() : '';
        const prevIsBlock = Boolean(prevTag && (COMPOSER_BLOCK_WRAPPERS.has(prevTag) || ['ul', 'ol', 'table', 'hr'].includes(prevTag)));
        if (/^[ \t\n]+$/.test(text) && (text.includes('\n') || (COMPOSER_STRUCTURAL.has(parentTag) && parentTag !== '#root')) && (COMPOSER_STRUCTURAL.has(parentTag) || prevIsBlock)) {
          return;
        }
        text = text.replace(/[ \t]*\n[ \t]*/g, ' ');
        if (!parent.childNodes.length && parentTag !== '#root') {
          text = text.replace(/^[ \t]+/, '');
        }
      }
      text = text.replace(/[\u2028\u2029]/g, '\n');
      if (text) parent.appendChild(doc.createTextNode(text));
    };

    const tagRe = /<\/?([A-Za-z][A-Za-z0-9:-]*)\b([^>]*?)(\/?)\s*>/g;
    let lastIndex = 0;
    let m;
    while ((m = tagRe.exec(source))) {
      if (m.index > lastIndex) appendText(source.slice(lastIndex, m.index));
      lastIndex = m.index + m[0].length;
      const raw = m[0];
      const name = m[1].toLowerCase();
      const closing = raw.charAt(1) === '/';
      const selfClosing = m[3] === '/' || COMPOSER_VOID.has(name);

      if (closing) {
        const target = COMPOSER_TAGS[name] || name;
        for (let i = stack.length - 1; i >= 1; i--) {
          if (stack[i].name === name || stack[i].tag === target) {
            stack.length = i;
            break;
          }
        }
        continue;
      }

      if (isDropped()) {
        if (!selfClosing) stack.push({ name, tag: name, el: null, depth: stack.length, inPre: false, dropSubtree: true });
        continue;
      }

      if (COMPOSER_DROP_SUBTREE.has(name)) {
        if (!selfClosing) stack.push({ name, tag: name, el: null, depth: stack.length, inPre: false, dropSubtree: true });
        continue;
      }

      if (COMPOSER_VOID.has(name)) {
        if (name === 'br' || name === 'hr') {
          const parent = currentParent();
          const parentTag = String((parent && parent.tagName) || '#root').toLowerCase();
          if (parent && !['ul', 'ol', 'table', 'thead', 'tbody', 'tr'].includes(parentTag)) {
            parent.appendChild(doc.createElement(name));
            semanticCount++;
          }
        }
        continue;
      }

      const mapped = COMPOSER_TAGS[name];
      if (!mapped) {
        if (!selfClosing) stack.push({ name, tag: name, el: null, depth: stack.length - 1, inPre: isInPre(), dropSubtree: false });
        continue;
      }

      const attrs = parseAttrs(m[2]);
      const parent = currentParent();
      const currentDepth = stack[stack.length - 1].depth;
      if (currentDepth >= HTML_MAX_DEPTH) {
        if (!selfClosing) stack.push({ name, tag: mapped, el: null, depth: currentDepth, inPre: isInPre(), dropSubtree: false });
        continue;
      }

      if (name === 'b' && /font-weight\s*:\s*(?:normal|400)\b/i.test(attrs.style)) {
        if (!selfClosing) stack.push({ name, tag: 'span', el: null, depth: currentDepth, inPre: isInPre(), dropSubtree: false });
        continue;
      }

      if (mapped === 'span') {
        const wrappers = [];
        if (/font-weight\s*:\s*(?:bold|bolder|[6-9]00)\b/i.test(attrs.style)) wrappers.push('strong');
        if (/font-style\s*:\s*italic\b/i.test(attrs.style)) wrappers.push('em');
        if (/text-decoration(?:-line)?\s*:[^;]*line-through/i.test(attrs.style)) wrappers.push('del');
        if (wrappers.length && parent) {
          let outer = null;
          let inner = null;
          for (const w of wrappers) {
            const el = doc.createElement(w);
            if (!outer) outer = el;
            if (inner) inner.appendChild(el);
            inner = el;
          }
          parent.appendChild(outer);
          semanticCount++;
          if (!selfClosing) {
            stack.push({
              name,
              tag: 'span',
              el: inner,
              depth: currentDepth + wrappers.length,
              inPre: isInPre() || /white-space\s*:\s*pre/i.test(attrs.style),
              dropSubtree: false,
            });
          }
        } else if (!selfClosing) {
          stack.push({
            name,
            tag: 'span',
            el: null,
            depth: currentDepth,
            inPre: isInPre() || /white-space\s*:\s*pre/i.test(attrs.style),
            dropSubtree: false,
          });
        }
        continue;
      }

      if (mapped === 'a') {
        if (/^(https?:|mailto:)/i.test(attrs.href) && parent) {
          const el = doc.createElement('a');
          el.href = attrs.href;
          el.target = '_blank';
          el.rel = 'noopener noreferrer';
          parent.appendChild(el);
          semanticCount++;
          if (!selfClosing) stack.push({ name, tag: 'a', el, depth: currentDepth + 1, inPre: isInPre(), dropSubtree: false });
        } else if (!selfClosing) {
          stack.push({ name, tag: 'a', el: null, depth: currentDepth, inPre: isInPre(), dropSubtree: false });
        }
        continue;
      }

      if (!parent) continue;
      const el = doc.createElement(mapped);
      if (mapped === 'ol') {
        const startMatch = /\bstart\s*=\s*(?:"(\d+)"|'(\d+)'|(\d+))/i.exec(m[2]);
        const startVal = startMatch ? Number.parseInt(startMatch[1] || startMatch[2] || startMatch[3], 10) : 1;
        if (Number.isSafeInteger(startVal) && startVal > 1) el.setAttribute('start', String(startVal));
      }
      parent.appendChild(el);
      if (mapped === 'p' || mapped === 'div') blockCount++;
      else semanticCount++;

      if (!selfClosing) {
        stack.push({
          name,
          tag: mapped,
          el,
          depth: currentDepth + 1,
          inPre: isInPre() || mapped === 'pre' || /white-space\s*:\s*pre/i.test(attrs.style),
          dropSubtree: false,
        });
      }
    }
    if (lastIndex < source.length) appendText(source.slice(lastIndex));

    const rootKids = Array.from(frag.childNodes || []);
    const nonEmptyKids = rootKids.filter((child) => !(child.nodeType === 3 && /^[ \t\n]*$/.test(child.nodeValue ?? child.data ?? '')));
    if (nonEmptyKids.length === 1 && nonEmptyKids[0].nodeType === 1) {
      const onlyEl = nonEmptyKids[0];
      const onlyTag = String(onlyEl.tagName || '').toLowerCase();
      if ((onlyTag === 'p' || onlyTag === 'div') && !hasComposerBlockDescendant(onlyEl)) {
        for (const child of rootKids) {
          if (child !== onlyEl) removeComposerChild(frag, child);
        }
        const innerKids = Array.from(onlyEl.childNodes || []);
        removeComposerChild(frag, onlyEl);
        for (const child of innerKids) {
          removeComposerChild(onlyEl, child);
          frag.appendChild(child);
        }
        blockCount = Math.max(0, blockCount - 1);
      }
    }

    const plainText = composerPlainTextOf(frag, null);
    const hasFormatting = semanticCount > 0 || blockCount > 1;
    return { fragment: frag, hasFormatting, plainText };
  }

  const AUTO_FORMAT_BLOCK_BOUNDARY = new Set(['div', 'p', 'ul', 'ol', 'blockquote', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'pre', 'table', 'hr']);
  const AUTO_FORMAT_HEADINGS = new Set(['h1', 'h2', 'h3', 'h4', 'h5', 'h6']);

  function composerNodeLowerTag(node) {
    return node && node.nodeType === 1 ? String(node.tagName || '').toLowerCase() : '';
  }

  function isComposerMentionNode(node) {
    if (!node || node.nodeType !== 1) return false;
    if (node.classList && typeof node.classList.contains === 'function' && node.classList.contains('mention')) return true;
    return Boolean(composerAttr(node, 'data-source-id'));
  }

  function composerSetCaret(doc, selection, node, offset) {
    if (!doc || !selection || typeof doc.createRange !== 'function' || !node) return;
    const range = doc.createRange();
    range.setStart(node, offset);
    range.collapse(true);
    if (typeof selection.removeAllRanges === 'function') selection.removeAllRanges();
    if (typeof selection.addRange === 'function') selection.addRange(range);
  }

  function placeCaretAtBlockStart(doc, selection, block) {
    if (!block) return;
    let target = block;
    while (target.firstChild) {
      const first = target.firstChild;
      if (first.nodeType === 3) {
        composerSetCaret(doc, selection, first, 0);
        return;
      }
      if (first.nodeType === 1) {
        const tag = composerNodeLowerTag(first);
        if (tag === 'br' || tag === 'ul' || tag === 'ol' || isComposerMentionNode(first)) {
          composerSetCaret(doc, selection, target, 0);
          return;
        }
        target = first;
        continue;
      }
      break;
    }
    composerSetCaret(doc, selection, block, 0);
  }

  function placeCaretAtBlockEnd(doc, selection, block) {
    if (!block) return;
    let target = block;
    while (target.lastChild) {
      const last = target.lastChild;
      if (last.nodeType === 3) {
        const len = (last.nodeValue ?? last.data ?? '').length;
        composerSetCaret(doc, selection, last, len);
        return;
      }
      if (last.nodeType === 1) {
        const tag = composerNodeLowerTag(last);
        if (tag === 'br') {
          const idx = Array.prototype.indexOf.call(target.childNodes, last);
          composerSetCaret(doc, selection, target, idx >= 0 ? idx : target.childNodes.length);
          return;
        }
        if (tag === 'ul' || tag === 'ol' || isComposerMentionNode(last)) {
          composerSetCaret(doc, selection, target, target.childNodes.length);
          return;
        }
        target = last;
        continue;
      }
      break;
    }
    composerSetCaret(doc, selection, target, (target.childNodes || []).length);
  }

  function ensureComposerBlockHasBr(doc, block) {
    if (!doc || !block) return;
    const kids = Array.from(block.childNodes || []);
    for (let i = kids.length - 1; i >= 0; i--) {
      const k = kids[i];
      if (k.nodeType === 3 && !(k.nodeValue ?? k.data ?? '')) block.removeChild(k);
    }
    const remaining = Array.from(block.childNodes || []);
    const hasContent = remaining.some((k) => {
      if (k.nodeType === 3) return (k.nodeValue ?? k.data ?? '').length > 0;
      if (k.nodeType === 1) {
        const tag = composerNodeLowerTag(k);
        return tag !== 'ul' && tag !== 'ol' && tag !== 'br';
      }
      return false;
    });
    const hasSubList = remaining.some((k) => {
      const t = composerNodeLowerTag(k);
      return t === 'ul' || t === 'ol';
    });
    const hasBr = remaining.some((k) => composerNodeLowerTag(k) === 'br');
    if (!hasContent && !hasBr) {
      const firstSub = remaining.find((k) => {
        const t = composerNodeLowerTag(k);
        return t === 'ul' || t === 'ol';
      });
      const br = doc.createElement('br');
      if (hasSubList && firstSub) block.insertBefore(br, firstSub);
      else block.appendChild(br);
    } else if (hasContent) {
      // Remove redundant leading/only extra <br> when real text exists? Keep one only at end if needed.
      const onlyBr = remaining.length > 1 && remaining.every((k) => composerNodeLowerTag(k) === 'br');
      if (onlyBr) {
        for (let i = 1; i < remaining.length; i++) block.removeChild(remaining[i]);
      }
    }
  }

  function containsRootNode(root, node) {
    if (!root || !node) return false;
    if (typeof root.contains === 'function') return root.contains(node);
    let cur = node;
    while (cur) {
      if (cur === root) return true;
      cur = cur.parentNode;
    }
    return false;
  }

  function hasPrecedingInlineContentOnLine(node, boundary) {
    let cur = node;
    while (cur && cur !== boundary) {
      let prev = cur.previousSibling;
      while (prev) {
        if (prev.nodeType === 3) {
          const val = normalizeComposerNewlines(prev.nodeValue ?? prev.data ?? '');
          const nl = val.lastIndexOf('\n');
          const after = nl >= 0 ? val.slice(nl + 1) : val;
          if (after.length > 0) return true;
          if (nl >= 0) return false;
        } else if (prev.nodeType === 1) {
          const tag = composerNodeLowerTag(prev);
          if (tag === 'br' || AUTO_FORMAT_BLOCK_BOUNDARY.has(tag)) return false;
          return true;
        }
        prev = prev.previousSibling;
      }
      cur = cur.parentNode;
    }
    return false;
  }

  function parseBlockTrigger(linePrefix) {
    if (!linePrefix) return null;
    if (/^([-*+\u2013\u2022])[ \u00a0]$/.test(linePrefix)) return { kind: 'ul', start: 1 };
    const om = /^(\d+)[.)][ \u00a0]$/.exec(linePrefix);
    if (om) return { kind: 'ol', start: Number.parseInt(om[1], 10) };
    if (/^>[ \u00a0]$/.test(linePrefix)) return { kind: 'blockquote', start: 1 };
    const hm = /^(#{1,6})[ \u00a0]$/.exec(linePrefix);
    if (hm) return { kind: 'h' + hm[1].length, start: 1 };
    return null;
  }

  function matchInlineTrigger(beforeText) {
    const trail = /([ \u00a0])$/.exec(beforeText);
    if (!trail) return null;
    const spaceChar = trail[1];
    const body = beforeText.slice(0, -1);
    if (!body) return null;
    const patterns = [
      { tag: 'strong', re: /(?:^|[\s(])(\*\*)([^\s*](?:[\s\S]*?[^\s*])?)\1$/ },
      { tag: 'del', re: /(?:^|[\s(])(~~)([^\s~](?:[\s\S]*?[^\s~])?)\1$/ },
      { tag: 'code', re: /(?:^|[\s(])(`)([^`\n]+)\1$/ },
      { tag: 'em', re: /(?:^|[\s(])(\*)([^\s*](?:[^*]*[^\s*])?)\1$/ },
    ];
    for (const p of patterns) {
      const m = p.re.exec(body);
      if (!m) continue;
      const delim = m[1];
      const inner = m[2];
      if (p.tag === 'code' && !/\S/.test(inner)) continue;
      const delimStart = body.length - (delim.length * 2 + inner.length);
      if (delimStart < 0) continue;
      if (p.tag === 'em' && delimStart > 0 && body[delimStart - 1] === '*') continue;
      return {
        tag: p.tag,
        prefix: body.slice(0, delimStart),
        inner,
        spaceChar,
      };
    }
    return null;
  }

  function applyComposerAutoFormat(root, doc, selection) {
    if (!root || !doc || !selection || !selection.rangeCount || !selection.isCollapsed) return false;
    const range = selection.getRangeAt(0);
    if (!range || !range.startContainer || range.startContainer.nodeType !== 3) return false;
    const textNode = range.startContainer;
    if (!containsRootNode(root, textNode)) return false;

    const ancestors = [];
    let cur = textNode.parentNode;
    while (cur && cur !== root) {
      ancestors.push(cur);
      cur = cur.parentNode;
    }
    for (const a of ancestors) {
      const tag = composerNodeLowerTag(a);
      if (tag === 'code' || tag === 'pre' || isComposerMentionNode(a)) return false;
    }

    const insideStructured = ancestors.some((a) => {
      const tag = composerNodeLowerTag(a);
      return tag === 'li' || tag === 'blockquote' || AUTO_FORMAT_HEADINGS.has(tag) || tag === 'table';
    });

    const rawText = String(textNode.nodeValue ?? textNode.data ?? '');
    const before = normalizeComposerNewlines(rawText.slice(0, range.startOffset));
    const tail = rawText.slice(range.startOffset);

    if (!insideStructured) {
      const directChild = ancestors.length ? ancestors[ancestors.length - 1] : textNode;
      const directTag = composerNodeLowerTag(directChild);
      const directBlock = (directTag === 'div' || directTag === 'p') && ancestors.length === 1 && textNode.parentNode === directChild
        ? directChild
        : null;
      const lastNl = before.lastIndexOf('\n');
      const linePrefix = lastNl >= 0 ? before.slice(lastNl + 1) : before;
      const trigger = parseBlockTrigger(linePrefix);
      const lineClear = trigger && (
        lastNl >= 0
          ? textNode.parentNode === root || Boolean(directBlock)
          : !hasPrecedingInlineContentOnLine(textNode, directBlock || root)
      );

      if (trigger && lineClear) {
        let outer;
        let target;
        if (trigger.kind === 'ul' || trigger.kind === 'ol') {
          outer = doc.createElement(trigger.kind);
          if (trigger.kind === 'ol' && Number.isSafeInteger(trigger.start) && trigger.start > 1) {
            outer.setAttribute('start', String(trigger.start));
          }
          target = doc.createElement('li');
          outer.appendChild(target);
        } else {
          outer = doc.createElement(trigger.kind);
          target = outer;
        }

        if (lastNl >= 0 && textNode.parentNode === root) {
          // Preserve text strictly before the `\n` separator.
          const beforeText = before.slice(0, lastNl);
          if (beforeText) {
            root.insertBefore(doc.createTextNode(beforeText), textNode);
          }
          textNode.nodeValue = tail;
          const toMove = [];
          let scan = textNode;
          while (scan) {
            if (scan.nodeType === 1) {
              const st = composerNodeLowerTag(scan);
              if (st === 'br' || AUTO_FORMAT_BLOCK_BOUNDARY.has(st)) break;
            }
            const next = scan.nextSibling;
            toMove.push(scan);
            scan = next;
          }
          const trailingBr = scan && scan.nodeType === 1 && composerNodeLowerTag(scan) === 'br' ? scan : null;
          root.insertBefore(outer, textNode);
          for (const n of toMove) {
            if (n.nodeType === 3 && !(n.nodeValue ?? n.data ?? '')) {
              if (n.parentNode) n.parentNode.removeChild(n);
            } else {
              target.appendChild(n);
            }
          }
          if (trailingBr && trailingBr.parentNode) trailingBr.parentNode.removeChild(trailingBr);
        } else if (directBlock) {
          textNode.nodeValue = tail;
          const kids = Array.from(directBlock.childNodes || []);
          for (let i = 0; i < kids.length; i++) {
            const k = kids[i];
            if (k.nodeType === 3 && !(k.nodeValue ?? k.data ?? '')) continue;
            if (i === kids.length - 1 && composerNodeLowerTag(k) === 'br') continue;
            target.appendChild(k);
          }
          root.insertBefore(outer, directBlock);
          root.removeChild(directBlock);
        } else if (textNode.parentNode === root) {
          const prevBr = textNode.previousSibling && composerNodeLowerTag(textNode.previousSibling) === 'br'
            ? textNode.previousSibling
            : null;
          if (prevBr) root.removeChild(prevBr);
          textNode.nodeValue = tail;
          const toMove = [];
          let scan = textNode;
          while (scan) {
            if (scan.nodeType === 1) {
              const st = composerNodeLowerTag(scan);
              if (st === 'br' || AUTO_FORMAT_BLOCK_BOUNDARY.has(st)) break;
            }
            const next = scan.nextSibling;
            toMove.push(scan);
            scan = next;
          }
          const trailingBr = scan && scan.nodeType === 1 && composerNodeLowerTag(scan) === 'br' ? scan : null;
          root.insertBefore(outer, textNode);
          for (const n of toMove) {
            if (n.nodeType === 3 && !(n.nodeValue ?? n.data ?? '')) {
              if (n.parentNode) n.parentNode.removeChild(n);
            } else {
              target.appendChild(n);
            }
          }
          if (trailingBr && trailingBr.parentNode) trailingBr.parentNode.removeChild(trailingBr);
        } else {
          return false;
        }

        ensureComposerBlockHasBr(doc, target);
        placeCaretAtBlockStart(doc, selection, target);
        return true;
      }
    }

    const inline = matchInlineTrigger(before);
    if (!inline) return false;
    const parent = textNode.parentNode;
    if (!parent) return false;
    if (inline.prefix) {
      parent.insertBefore(doc.createTextNode(inline.prefix), textNode);
    }
    const el = doc.createElement(inline.tag);
    el.appendChild(doc.createTextNode(inline.inner));
    parent.insertBefore(el, textNode);
    const afterNode = doc.createTextNode(inline.spaceChar + tail);
    parent.insertBefore(afterNode, textNode);
    parent.removeChild(textNode);
    composerSetCaret(doc, selection, afterNode, 1);
    return true;
  }

  function closestBlockInRoot(root, node, tagSet) {
    let cur = node && node.nodeType === 3 ? node.parentNode : node;
    while (cur && cur !== root) {
      if (cur.nodeType === 1 && tagSet.has(composerNodeLowerTag(cur))) return cur;
      cur = cur.parentNode;
    }
    return null;
  }

  function isComposerBlockDirectEmpty(block) {
    if (!block) return true;
    for (const child of Array.from(block.childNodes || [])) {
      if (child.nodeType === 3) {
        if ((child.nodeValue ?? child.data ?? '').replace(/[\u200b\ufeff]/g, '').length > 0) return false;
      } else if (child.nodeType === 1) {
        const tag = composerNodeLowerTag(child);
        if (tag === 'br' || tag === 'ul' || tag === 'ol') continue;
        return false;
      }
    }
    return true;
  }

  function hasInlineContentBefore(node, rootBlock) {
    let cur = node;
    while (cur && cur !== rootBlock) {
      let prev = cur.previousSibling;
      while (prev) {
        if (prev.nodeType === 3) {
          if ((prev.nodeValue ?? prev.data ?? '').replace(/[\u200b\ufeff]/g, '').length > 0) return true;
        } else if (prev.nodeType === 1) {
          if (composerNodeLowerTag(prev) === 'br') return true;
          if (!isComposerBlockDirectEmpty(prev) || isComposerMentionNode(prev)) return true;
        }
        prev = prev.previousSibling;
      }
      cur = cur.parentNode;
    }
    return false;
  }

  function isSelectionAtStartOfBlock(range, block) {
    if (!range || !range.collapsed || !block) return false;
    if (range.startContainer === block) {
      for (let i = 0; i < range.startOffset; i++) {
        const k = block.childNodes[i];
        if (!k) continue;
        if (k.nodeType === 3 && (k.nodeValue ?? k.data ?? '').replace(/[\u200b\ufeff]/g, '').length > 0) return false;
        if (k.nodeType === 1 && composerNodeLowerTag(k) !== 'br') {
          if (!isComposerBlockDirectEmpty(k) || isComposerMentionNode(k)) return false;
        }
      }
      return true;
    }
    if (range.startOffset > 0 && range.startContainer.nodeType === 3) {
      const pre = (range.startContainer.nodeValue ?? range.startContainer.data ?? '').slice(0, range.startOffset);
      if (pre.replace(/[\u200b\ufeff]/g, '').length > 0) return false;
    } else if (range.startOffset > 0 && range.startContainer.nodeType === 1) {
      for (let i = 0; i < range.startOffset; i++) {
        const k = range.startContainer.childNodes[i];
        if (!k) continue;
        if (k.nodeType === 3 && (k.nodeValue ?? k.data ?? '').length > 0) return false;
        if (k.nodeType === 1 && (!isComposerBlockDirectEmpty(k) || isComposerMentionNode(k) || composerNodeLowerTag(k) === 'br')) return false;
      }
    }
    return !hasInlineContentBefore(range.startContainer, block);
  }

  function outdentListItem(doc, selection, li) {
    const list = li && li.parentNode;
    const outerLi = list && list.parentNode;
    const outerList = outerLi && outerLi.parentNode;
    if (!list || !outerLi || composerNodeLowerTag(outerLi) !== 'li' || !outerList) return false;
    const following = [];
    let scan = li.nextSibling;
    while (scan) {
      const next = scan.nextSibling;
      if (scan.nodeType === 1 && composerNodeLowerTag(scan) === 'li') following.push(scan);
      scan = next;
    }
    if (following.length) {
      const sub = doc.createElement(composerNodeLowerTag(list));
      for (const f of following) sub.appendChild(f);
      li.appendChild(sub);
    }
    outerList.insertBefore(li, outerLi.nextSibling);
    if (!Array.from(list.childNodes || []).some((n) => composerNodeLowerTag(n) === 'li')) {
      outerLi.removeChild(list);
      ensureComposerBlockHasBr(doc, outerLi);
    }
    ensureComposerBlockHasBr(doc, li);
    placeCaretAtBlockStart(doc, selection, li);
    return true;
  }

  function unwrapListItemToDiv(doc, selection, li) {
    const list = li && li.parentNode;
    const listParent = list && list.parentNode;
    if (!list || !listParent) return false;
    const following = [];
    let scan = li.nextSibling;
    while (scan) {
      const next = scan.nextSibling;
      if (scan.nodeType === 1 && composerNodeLowerTag(scan) === 'li') following.push(scan);
      scan = next;
    }
    const div = doc.createElement('div');
    while (li.firstChild) {
      const ch = li.firstChild;
      const t = composerNodeLowerTag(ch);
      if (t === 'ul' || t === 'ol') break;
      div.appendChild(ch);
    }
    const nestedAfter = Array.from(li.childNodes || []);
    list.removeChild(li);

    ensureComposerBlockHasBr(doc, div);

    const hasRemaining = Array.from(list.childNodes || []).some((n) => composerNodeLowerTag(n) === 'li');
    let insertAnchor = list.nextSibling;
    if (!hasRemaining) {
      insertAnchor = list.nextSibling;
      listParent.replaceChild(div, list);
    } else {
      listParent.insertBefore(div, insertAnchor);
    }
    let tailAnchor = div.nextSibling;
    for (const sub of nestedAfter) {
      listParent.insertBefore(sub, tailAnchor);
      tailAnchor = sub.nextSibling;
    }
    if (following.length) {
      const tailList = doc.createElement(composerNodeLowerTag(list));
      if (composerNodeLowerTag(list) === 'ol') {
        const rawStart = Number.parseInt(composerAttr(list, 'start'), 10);
        const base = Number.isSafeInteger(rawStart) && rawStart >= 1 ? rawStart : 1;
        const priorCount = Array.from(list.childNodes || []).filter((n) => composerNodeLowerTag(n) === 'li').length;
        const nextStart = base + priorCount + 1;
        if (nextStart > 1) tailList.setAttribute('start', String(nextStart));
      }
      for (const f of following) tailList.appendChild(f);
      listParent.insertBefore(tailList, tailAnchor);
    }
    placeCaretAtBlockStart(doc, selection, div);
    return true;
  }

  function handleComposerEditKey(root, doc, selection, event) {
    if (!root || !doc || !selection || !selection.rangeCount || !event || event.isComposing) return false;
    const range = selection.getRangeAt(0);
    if (!range || !containsRootNode(root, range.startContainer)) return false;

    const key = String(event.key || '');
    const noMods = !event.metaKey && !event.ctrlKey && !event.altKey;

    if (key === 'Enter' && noMods && !event.shiftKey) {
      const li = closestBlockInRoot(root, range.startContainer, new Set(['li']));
      if (li) {
        if (typeof event.preventDefault === 'function') event.preventDefault();
        if (!range.collapsed && typeof range.deleteContents === 'function') range.deleteContents();
        const hasSubList = Array.from(li.childNodes || []).some((n) => {
          const t = composerNodeLowerTag(n);
          return t === 'ul' || t === 'ol';
        });
        if (!hasSubList && isComposerBlockDirectEmpty(li)) {
          if (composerNodeLowerTag(li.parentNode && li.parentNode.parentNode) === 'li') {
            return outdentListItem(doc, selection, li);
          }
          return unwrapListItemToDiv(doc, selection, li);
        }
        const newLi = doc.createElement('li');
        if (typeof doc.createRange === 'function' && typeof range.extractContents === 'function') {
          const tailRange = doc.createRange();
          tailRange.setStart(range.startContainer, range.startOffset);
          const firstSubList = Array.from(li.childNodes || []).find((n) => {
            const t = composerNodeLowerTag(n);
            return t === 'ul' || t === 'ol';
          });
          if (firstSubList && typeof tailRange.setEndBefore === 'function') {
            tailRange.setEndBefore(firstSubList);
          } else {
            tailRange.setEnd(li, (li.childNodes || []).length);
          }
          const extracted = tailRange.extractContents();
          if (extracted && extracted.childNodes && extracted.childNodes.length) {
            newLi.appendChild(extracted);
          }
        }
        ensureComposerBlockHasBr(doc, li);
        ensureComposerBlockHasBr(doc, newLi);
        li.parentNode.insertBefore(newLi, li.nextSibling);
        placeCaretAtBlockStart(doc, selection, newLi);
        return true;
      }

      const heading = closestBlockInRoot(root, range.startContainer, AUTO_FORMAT_HEADINGS);
      if (heading) {
        if (typeof event.preventDefault === 'function') event.preventDefault();
        if (!range.collapsed && typeof range.deleteContents === 'function') range.deleteContents();
        const div = doc.createElement('div');
        if (typeof doc.createRange === 'function' && typeof range.extractContents === 'function') {
          const tailRange = doc.createRange();
          tailRange.setStart(range.startContainer, range.startOffset);
          tailRange.setEnd(heading, (heading.childNodes || []).length);
          const extracted = tailRange.extractContents();
          if (extracted && extracted.childNodes && extracted.childNodes.length) {
            div.appendChild(extracted);
          }
        }
        ensureComposerBlockHasBr(doc, heading);
        ensureComposerBlockHasBr(doc, div);
        heading.parentNode.insertBefore(div, heading.nextSibling);
        placeCaretAtBlockStart(doc, selection, div);
        return true;
      }

      const blockquote = closestBlockInRoot(root, range.startContainer, new Set(['blockquote']));
      if (blockquote && isComposerBlockDirectEmpty(blockquote)) {
        if (typeof event.preventDefault === 'function') event.preventDefault();
        const div = doc.createElement('div');
        div.appendChild(doc.createElement('br'));
        blockquote.parentNode.replaceChild(div, blockquote);
        placeCaretAtBlockStart(doc, selection, div);
        return true;
      }
      return false;
    }

    if (key === 'Backspace' && noMods && !event.shiftKey && range.collapsed) {
      const li = closestBlockInRoot(root, range.startContainer, new Set(['li']));
      if (li && isSelectionAtStartOfBlock(range, li)) {
        if (typeof event.preventDefault === 'function') event.preventDefault();
        if (composerNodeLowerTag(li.parentNode && li.parentNode.parentNode) === 'li') {
          return outdentListItem(doc, selection, li);
        }
        return unwrapListItemToDiv(doc, selection, li);
      }

      const block = closestBlockInRoot(root, range.startContainer, new Set(['blockquote', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6']));
      if (block && isSelectionAtStartOfBlock(range, block)) {
        if (typeof event.preventDefault === 'function') event.preventDefault();
        const div = doc.createElement('div');
        while (block.firstChild) div.appendChild(block.firstChild);
        ensureComposerBlockHasBr(doc, div);
        block.parentNode.replaceChild(div, block);
        placeCaretAtBlockStart(doc, selection, div);
        return true;
      }
      return false;
    }

    if (key === 'Tab' && noMods) {
      const li = closestBlockInRoot(root, range.startContainer, new Set(['li']));
      if (!li) return false;
      if (typeof event.preventDefault === 'function') event.preventDefault();
      if (!event.shiftKey) {
        let prev = li.previousSibling;
        while (prev && prev.nodeType !== 1) prev = prev.previousSibling;
        if (!prev || composerNodeLowerTag(prev) !== 'li') return true;
        const listTag = composerNodeLowerTag(li.parentNode) || 'ul';
        let targetSub = null;
        for (let i = (prev.childNodes || []).length - 1; i >= 0; i--) {
          const ch = prev.childNodes[i];
          if (ch.nodeType === 1) {
            const ct = composerNodeLowerTag(ch);
            if (ct === 'ul' || ct === 'ol') targetSub = ch;
            break;
          }
          if (ch.nodeType === 3 && (ch.nodeValue ?? ch.data ?? '').trim()) break;
        }
        if (!targetSub) {
          targetSub = doc.createElement(listTag);
          prev.appendChild(targetSub);
        }
        targetSub.appendChild(li);
        ensureComposerBlockHasBr(doc, li);
        placeCaretAtBlockEnd(doc, selection, li);
        return true;
      }
      if (composerNodeLowerTag(li.parentNode && li.parentNode.parentNode) === 'li') {
        return outdentListItem(doc, selection, li);
      }
      return true;
    }

    return false;
  }

  return {
    renderMarkdown, renderSummary, summaryPlainText, summarySupportingText,
    sanitizeComposerHtml, serializeComposerNode,
    applyComposerAutoFormat, handleComposerEditKey,
  };
});
