/* Shared, once-only initialization inside an opaque style specimen. */
(()=>{
 const nonce=document.currentScript?.nonce||'';let pending;
 // REQ-PAP-322 / DET-PAP-317: activate a specimen preference, not just its canvas.
 function activateAppearance(){
  const appearance=document.documentElement.dataset.papyrusAppearance;
  if(!['light','dark'].includes(appearance))return;
  const media=query=>String(query).replace(/\(\s*prefers-color-scheme\s*:\s*(light|dark)\s*\)/gi,(_,mode)=>mode.toLowerCase()===appearance?'(min-width: 0px)':'(max-width: 0px)');
  for(const node of [document.documentElement,document.body]){
   node.dataset.theme=appearance;node.dataset.colorMode=appearance;
   node.classList.remove('light','dark');node.classList.add(appearance);
  }
  const nativeMatchMedia=window.matchMedia.bind(window);
  window.matchMedia=query=>nativeMatchMedia(media(query));
  // Decode only our embedded source into a runtime CSSOM. Stored CSS stays exact.
  for(const link of document.querySelectorAll('link[rel="stylesheet"]')){
   const href=link.getAttribute('href')||'';if(!href.startsWith('data:text/css'))continue;
   const comma=href.indexOf(','),header=href.slice(0,comma),payload=href.slice(comma+1);
   const css=header.includes(';base64')?new TextDecoder().decode(Uint8Array.from(atob(payload),c=>c.charCodeAt(0))):decodeURIComponent(payload);
   const style=document.createElement('style');style.textContent=css;link.replaceWith(style);
  }
  const visit=rules=>{for(const rule of rules){if(rule.media)rule.media.mediaText=media(rule.media.mediaText);if(rule.cssRules)visit(rule.cssRules);}};
  for(const sheet of document.styleSheets)visit(sheet.cssRules);
 }

 window.PapyrusStyleSpecimenRun=()=>pending||(pending=(async()=>{
  activateAppearance();
  const diagnostics=[];const note=(code,message)=>{if(diagnostics.length<19)diagnostics.push({code,message});};
  addEventListener('securitypolicyviolation',()=>note('RESOURCE_BLOCKED','A specimen resource or navigation was blocked by the isolated renderer.'));
  addEventListener('error',()=>note('RUNTIME_ERROR','A component script reported a runtime error.'));
  const payload=document.getElementById('style-specimen-scripts');
  const scripts=payload?JSON.parse(payload.textContent):[];payload?.remove();
  for(const script of scripts){
   const node=document.createElement('script');if(nonce)node.nonce=nonce;if(script.module)node.type='module';node.textContent=script.source;
   const loaded=script.module?new Promise(resolve=>{node.onload=resolve;node.onerror=()=>{note('RUNTIME_ERROR','A module could not finish loading.');resolve();};}):null;
   document.body.append(node);if(loaded)await loaded;
  }
  await document.fonts.ready;await new Promise(resolve=>setTimeout(resolve,0));return diagnostics;
 })());
})();
