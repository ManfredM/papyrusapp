/* Selection observations are data only; the trusted host owns comment controls. */
(()=>{
 let selected=null,locked=null,enabled=false,lastRaw=null;
 function publish(){
  if(!enabled||!selected||!selected.isConnected)return;
  const r=selected.getBoundingClientRect(),quote=Array.from(selected.textContent||'').slice(0,8000).join('');let n=selected,path=[];
  while(n&&n!==document.body&&path.length<65){path.unshift(Array.prototype.indexOf.call(n.parentNode.childNodes,n));n=n.parentNode;}
  const record={target:selected.outerHTML,evidence:{elementId:selected.closest('[data-papyrus-element]')?.getAttribute('data-papyrus-element')||null,anchorId:selected.id||'',anchorPath:path,startOffset:0,endOffset:Array.from(quote).length,quotedText:quote,bounds:{x:r.x,y:r.y,width:r.width,height:r.height}}};
  parent.postMessage({type:'style-selection',record},'*');
 }
 function choose(raw,widen){if(locked||!enabled||!raw||!window.PapyrusCommentScope)return;const target=window.PapyrusCommentScope.pickCommentTarget(raw,document.body,n=>getComputedStyle(n).display,widen);if(target){selected=target;publish();}}
 addEventListener('mouseover',e=>{lastRaw=e.target;choose(lastRaw,e.altKey);});
 addEventListener('keydown',e=>{if(e.key==='Alt')choose(lastRaw,true);if(e.key==='Enter'&&!e.defaultPrevented&&!e.target.closest('input,textarea,select,button,[contenteditable=true]')){e.preventDefault();parent.postMessage({type:'style-selection-open'},'*');}});
 addEventListener('keyup',e=>{if(e.key==='Alt')choose(lastRaw,false);});
 addEventListener('message',e=>{if(e.source!==parent)return;if(e.data?.type==='style-selection-lock'){const path=e.data.anchorPath;if(path===null){locked=null;choose(lastRaw,false);return;}if(!Array.isArray(path)||path.length>64||!path.every(n=>Number.isInteger(n)&&n>=0))return;let node=document.body;for(const index of path)node=node?.childNodes[index];if(node?.nodeType===1&&node!==document.body){locked=node;selected=node;publish();}return;}if(e.data?.type==='papyrus-comments-enabled'){enabled=!!e.data.enabled;if(enabled){if(!selected)choose(lastRaw,false);else publish();}}});
 addEventListener('scroll',publish);addEventListener('resize',publish);new ResizeObserver(publish).observe(document.body);new MutationObserver(publish).observe(document.body,{subtree:true,childList:true,characterData:true,attributes:true});document.fonts?.addEventListener('loadingdone',publish);
})();
