/* The wrapper owns isolation and forwarding; authored content lives only in its child. */
(function(root){
 function host(){
  const config=JSON.parse(document.getElementById('style-host-config').textContent);document.getElementById('style-host-config').remove();
  const child=document.createElement('iframe');child.title='Style specimen';child.setAttribute('sandbox','allow-scripts');child.style.colorScheme='only '+config.appearance;
  const incoming=new Set(['style-preview-progress','papyrus-comments-enabled','papyrus-composer-enabled','papyrus-open-comment','style-comment-mode','style-comment-result']);
  const outgoing=new Set(['style-preview-scroll','style-preview-dismiss','style-selection','style-selection-open','style-preview-ready']);
  const queued=new Map();let ready=false,loaded=false,readyMessage=null;
  // Resource loading may let the child finish before this wrapper's load.
  // Parent load handling must run before the readiness acknowledgement.
  addEventListener('load',()=>{loaded=true;if(readyMessage)parent.postMessage(readyMessage,'*');});
  const bounded=data=>{try{return data&&typeof data==='object'&&new TextEncoder().encode(JSON.stringify(data)).byteLength<=65536;}catch{return false;}};
  addEventListener('message',event=>{
   const data=event.data;if(!bounded(data))return;
   if(event.source===parent&&incoming.has(data.type)){if(ready)child.contentWindow.postMessage(data,'*');else queued.set(data.type,data);return;}
   if(event.source!==child.contentWindow||!outgoing.has(data.type))return;
   if(data.type==='style-preview-ready'){
    if(data.nonce!==config.nonce)return;readyMessage=data;ready=true;for(const message of queued.values())child.contentWindow.postMessage(message,'*');queued.clear();
    if(config.expanded&&document.hasFocus())child.focus();
    if(loaded)parent.postMessage(data,'*');return;
   }
   if(data.type==='style-selection'){
    const record=data.record,e=record?.evidence,r=e?.bounds;
    if(typeof record?.target!=='string'||!Array.isArray(e?.anchorPath)||e.anchorPath.length>64||typeof e?.quotedText!=='string'||!r||![r.x,r.y,r.width,r.height].every(Number.isFinite)||r.width<0||r.height<0)return;
    window.PapyrusCommentSelection?.offer(record);return;
   }
   if(data.type==='style-selection-open'){window.PapyrusCommentSelection?.open();return;}
   parent.postMessage(data,'*');
  });
  addEventListener('focus',()=>{if(config.expanded&&ready&&document.activeElement===document.body)child.focus();});
  addEventListener('keydown',e=>{if(config.expanded&&e.key==='Escape'&&!e.defaultPrevented){e.preventDefault();parent.postMessage({type:'style-preview-dismiss',nonce:config.nonce},'*');}});
  // Only the trusted helper can dispatch this lifecycle event in the host.
  addEventListener('papyrus-selection-lock',event=>{const path=event.detail;if(path!==null&&(!Array.isArray(path)||path.length>64||!path.every(n=>Number.isInteger(n)&&n>=0)))return;child.contentWindow.postMessage({type:'style-selection-lock',anchorPath:path},'*');});
  child.srcdoc=config.html;document.body.append(child);
 }
 // Shared trusted wrapper adapter; authored child frames cannot call its submit hook.
 function commentAdapter({nonce,labels}){
  const send=document.querySelector('[data-act="send"]'),box=send.parentElement.parentElement,actions=send.parentElement;
  box.dataset.styleComment='';box.style.width='min(430px,calc(100vw - 16px))';actions.style.flexWrap='wrap';
  send.textContent=labels.style;send.dataset.destination='style';const all=send.cloneNode(true);all.textContent=labels.all;all.dataset.destination='all';actions.append(all);
  const notice=document.createElement('p');notice.setAttribute('role','status');notice.style.cssText='margin:0;font:13px -apple-system,sans-serif';box.append(notice);
  let destination='style',enabled=false;
  box.addEventListener('click',event=>{if(event.target.dataset.destination)destination=event.target.dataset.destination;},true);
  window.PapyrusCommentOptions={preserveDraft:true,
   onDraft(draft){parent.postMessage({type:'style-comment-draft',nonce,...draft},'*');},
   submit(draft){if(!enabled)return;notice.textContent='';send.disabled=all.disabled=true;parent.postMessage({type:'style-comment-submit',nonce,destination,...draft},'*');}};
  addEventListener('message',event=>{if(event.source!==parent)return;const data=event.data||{};
   if(data.type==='style-comment-mode'){const next=!!data.enabled;if(!next||next!==enabled)notice.textContent=data.reason||'';enabled=next;send.disabled=all.disabled=!enabled;}
   if(data.type==='style-comment-result'){if(data.ok){box.querySelector('[data-act=cancel]').click();}notice.textContent=data.message||'';send.disabled=all.disabled=!enabled;}
  });
 }
 function commentAdapterSource(options){return '('+commentAdapter.toString()+')('+JSON.stringify(options).replace(/</g,'\\u003c')+');';}
 function wrap({html,nonce,appearance,expanded=false,origin='',chrome=''}){
  const config=JSON.stringify({html,nonce,appearance,expanded}).replace(/</g,'\\u003c');
  const base=String(origin).replace(/["'<>\s]/g,'');
  // REQ-PAP-329 / DET-PAP-324: shared comment chrome stays outside authored content.
  const styles=expanded?'<link rel="stylesheet" href="'+base+'/tokens.css"><link rel="stylesheet" href="'+base+'/components.css">':'';
  return '<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src \'none\'; script-src '+base+' \'unsafe-inline\'; style-src '+base+' data: \'unsafe-inline\'; img-src data:; font-src data:; connect-src \'none\'; frame-src \'none\'; object-src \'none\'; base-uri \'none\'; form-action \'none\'">'+styles+'<style>html,body{margin:0;width:100%;height:100%;overflow:hidden}iframe{display:block;width:100%;height:100%;border:0}</style></head><body><script type="application/json" id="style-host-config">'+config+'</script><script>('+host.toString()+')();</script>'+chrome+'</body></html>';
 }
 root.PapyrusStylePreviewHost={wrap,commentAdapterSource};
})(window);
