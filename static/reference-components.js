// GENERATED from design-system/reference-components.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
// REQ-PAP-338 / DET-PAP-333: canonical graph components shared by fixture and app.
(function(root){
  'use strict';
  let nextId=0;
  // Previews never run a document's scripts: their frames are sandboxed without
  // them. Dropping the script elements keeps the browser from reporting every
  // blocked script as an error (issue #1191).
  const inertHTML=html=>String(html).replace(/<script\b[^>]*>[\s\S]*?<\/script\s*>/gi,'').replace(/<base\b(?:[^>"']|"[^"]*"|'[^']*')*>/gi,'').replace(/<meta\b(?:[^>"']|"[^"]*"|'[^']*')*>/gi,tag=>/\bhttp-equiv\s*=/i.test(tag)?'':tag);
  function referencePreview(options={}){
    const S=root.PapyrusSignal,document=options.document||root.document,n=(tag,data)=>S.node(tag,{document,...data});
    if(!options.id||!options.title)throw new TypeError('preview id and title required');
    if(options.onRetry!=null&&typeof options.onRetry!=='function')throw new TypeError('preview Retry callback must be a function');
    // REQ-PAP-357 / DET-PAP-350: browse/search uses a flow preview, while graph defaults retain incoming navigation.
    const layout=options.layout||'graph';if(!['graph','flow'].includes(layout))throw new TypeError('unsupported preview layout');
    const flow=layout==='flow',summary=options.summary;
    const summaryStates=['current','pending','stale','partial','empty','unavailable','failed','disabled','not_configured','ineligible'];
    // DET-PAP-422 (issue #1697): summary:false is a read-only picture with no note.
    if(summary===false&&options.readOnly!==true)throw new TypeError('a preview without a note must be read-only');
    if(summary!=null&&summary!==false&&(!summaryStates.includes(summary.state)||typeof summary.label!=='string'||(summary.text!=null&&typeof summary.text!=='string')))throw new TypeError('invalid preview summary');
    const summaryPresentation=options.summaryPresentation||'inline';
    if(!['inline','external','overlay'].includes(summaryPresentation))throw new TypeError('unsupported summary presentation');
    const actionPresentation=options.actionPresentation||'footer';
    if(!['footer','overlay'].includes(actionPresentation)||summaryPresentation==='overlay'&&actionPresentation!=='overlay')throw new TypeError('unsupported action presentation');
    // REQ-PAP-357 / DET-PAP-350: bounded content cards share the canonical
    // preview without changing omitted-option spatial or graph consumers.
    const actionPlacement=options.actionPlacement??'corner',centered=actionPlacement==='center';
    if(!['corner','center'].includes(actionPlacement))throw new TypeError('invalid overlay action placement');
    if(centered&&(!flow||options.kind!=='document'||actionPresentation!=='overlay'||summaryPresentation!=='overlay'))throw new TypeError('centered content cards require a flow document overlay');
    const contentSlots=['titleNode','supporting','path','size','previewContent'];
    if(!centered&&contentSlots.some(key=>options[key]!=null))throw new TypeError('content-card slots require centered presentation');
    const ownedSlots=new Set();
    const unowned=(value,label)=>{if(value?.nodeType!==1||value.ownerDocument!==document||value.parentNode||ownedSlots.has(value))throw new TypeError('invalid unowned '+label+' slot');ownedSlots.add(value);};
    if(options.titleNode!=null){unowned(options.titleNode,'title');if(!options.titleNode.classList.contains('editable-label'))throw new TypeError('content-card titleNode requires canonical Editable Label');}
    if(options.supporting!=null){for(const value of Array.isArray(options.supporting)?options.supporting:[options.supporting]){if(typeof value==='string'){if(!value.trim())throw new TypeError('supporting Version text required');}else unowned(value,'supporting');}}
    if(options.path!=null&&(typeof options.path!=='string'||!options.path.trim()))throw new TypeError('invalid document path');
    if(options.size!=null&&(!Number.isFinite(options.size)||options.size<=0))throw new TypeError('invalid content-card size');
    if(options.previewContent!=null)unowned(options.previewContent,'previewContent');
    if(centered&&options.previewContent!=null&&options.preview!=null)throw new TypeError('fixture previewContent cannot own an asynchronous preview');
    if(centered&&options.preview!=null){const value=options.preview,ready=value?.state==='ready',html=typeof value?.html==='string',image=typeof value?.imageUrl==='string';if(!value||!['pending','ready','unavailable'].includes(value.state)||ready&&html===image||image&&!/^(blob:[^\s]+|data:image\/png;base64,[A-Za-z0-9+/=]+)$/.test(value.imageUrl)||value.reason!=null&&typeof value.reason!=='string')throw new TypeError('invalid reference preview state');}
    if(centered&&options.actions!=null&&(typeof options.actions!=='object'||Array.isArray(options.actions)||['onMove','onMoveToIdentity','onTransfer','onGraph','onArchive','onUnarchive','onDelete'].some(key=>options.actions[key]!=null&&typeof options.actions[key]!=='function')))throw new TypeError('invalid content-card action callbacks');
    // DET-PAP-360 (issue #1185): current-work content cards carry activity,
    // the open-document marker and entry actions instead of lifecycle actions.
    if(options.activity!=null&&(!centered||typeof options.activity.text!=='string'||!options.activity.text.trim()||!['live','success','caution','info'].includes(options.activity.variant)))throw new TypeError('invalid content-card activity');
    if(options.current!=null&&(!centered||typeof options.current.label!=='string'||!options.current.label.trim()))throw new TypeError('invalid content-card current marker');
    if(centered&&options.actions!=null&&['onOpenEntry','onReveal','onClose'].some(key=>options.actions[key]!=null&&typeof options.actions[key]!=='function'))throw new TypeError('invalid content-card entry callbacks');
    if(centered&&options.actions!=null&&['onOpenEntry','onReveal','onClose'].some(key=>typeof options.actions[key]==='function')&&['onMove','onMoveToIdentity','onTransfer','onGraph','onArchive','onUnarchive','onDelete'].some(key=>typeof options.actions[key]==='function'))throw new TypeError('entry actions exclude lifecycle actions');
    const labels=options.labels||{},isDocument=options.kind==='document';let content;
    if(options.readOnly!=null&&typeof options.readOnly!=='boolean')throw new TypeError('invalid preview permission');
    if(options.readOnly){
      if(!flow||!isDocument||actionPresentation!=='overlay'||summaryPresentation!=='overlay'||typeof options.archived!=='boolean')throw new TypeError('read-only overlay requires a flow document');
      return actionablePreview(options);
    }
    if(options.actions!=null){
      if(actionPresentation==='overlay'){
        const keys=['onMove','onMoveToIdentity','onTransfer','onGraph','onArchive','onUnarchive','onDelete'];
        const invalid=centered?typeof options.actions!=='object'||Array.isArray(options.actions)||keys.some(key=>options.actions[key]!=null&&typeof options.actions[key]!=='function'):['onArchive','onUnarchive','onDelete'].some(key=>typeof options.actions[key]!=='function')||options.actions.onTransfer!=null&&typeof options.actions.onTransfer!=='function';
        if(!flow||!isDocument||summaryPresentation!=='overlay'||typeof options.archived!=='boolean'||invalid)throw new TypeError('overlay lifecycle actions require a flow document, archive state and callbacks');
        return actionablePreview(options);
      }
      if(!flow||!isDocument||typeof options.actions.onDelete!=='function'||typeof options.actions.onTransfer!=='function')throw new TypeError('preview lifecycle actions require a flow document and both callbacks');
      return actionablePreview(options);
    }
    if(actionPresentation==='overlay')throw new TypeError('overlay lifecycle actions required');
    const wrapper=content=>{const element=n('div',{className:'rg-node'+(flow?' rg-node--flow':''),content});if(flow)element.controller={setInspected(value){element.dataset.inspected=String(Boolean(value));}};return element;};
    if(options.kind==='directory'){
      const openLabel=(labels.folderOpen||(title=>'Open context: '+title))(options.title);
      const folder=S.iconButton({document,symbol:'folder',label:openLabel,title:openLabel,onClick:()=>options.onOpen?.()});
      const unavailable=options.available===false;
      const card=S.card({document,leading:folder,title:options.title,supporting:n('div',{content:[...(unavailable?[S.badge({document,text:labels.directoryUnavailable||'Directory unavailable',variant:'error'})]:[]),n('span',{text:options.detail||''})]}),actions:unavailable?S.button({document,text:labels.replaceDirectory||'Choose replacement',onClick:()=>options.onReplaceDirectory?.()}):null});
      card.classList.add('rg-node-control');card.dataset.nodeId=options.id;
      return wrapper(card);
    }
    if(isDocument){
      const frame=n('iframe',{className:'rg-mini-frame',attributes:{sandbox:'',tabindex:'-1',title:options.title+' miniature preview','aria-hidden':'true'}});frame.srcdoc=(flow?'<meta http-equiv="Content-Security-Policy" content="default-src &apos;none&apos;; style-src &apos;unsafe-inline&apos;; img-src data: blob:; font-src data:; base-uri &apos;none&apos;; form-action &apos;none&apos;">':'')+inertHTML(options.html||'');
      const meta=n('div',{className:'rg-document-meta',content:[...(options.versionBadge?[S.badge({document,...options.versionBadge})]:[]),n('span',{text:options.detail||''})]});
      content=S.card({document,...(flow?{contentOrder:'preview'}:{}),title:options.title,supporting:meta,content:[n('div',{className:'rg-mini',content:frame}),...(summary&&summaryPresentation==='inline'?[n('div',{className:'rg-document-summary',attributes:{'data-summary-state':summary.state},content:[...(summary.state==='current'?[]:[S.badge({document,text:summary.label,variant:['failed','unavailable'].includes(summary.state)?'error':'outline'})]),...(summary.text?[S.summaryText({document,text:summary.text})]:[])]})]:[])]});
    }else if(flow&&options.kind==='folder'){
      content=S.card({document,leading:S.materialIcon({document,symbol:'folder'}),title:options.title,supporting:options.detail||''});
    }else if(options.kind==='library_folder'){
      const unavailable=options.available===false;
      const supporting=unavailable
        ?n('div',{content:[S.badge({document,text:labels.libraryFolderUnavailable||'No longer in your library',variant:'error'}),...(options.detail?[n('span',{text:options.detail})]:[])]})
        :(options.detail||'');
      content=S.card({document,titleNode:n('span',{className:'rg-source-copy',content:[S.materialIcon({document,symbol:'folder'}),n('strong',{text:options.title})]}),supporting});
    }else content=S.card({document,titleNode:n('span',{className:'rg-source-copy',content:[S.materialIcon({document,symbol:options.kind==='directory'?'folder':'description'}),n('strong',{text:options.title})]}),supporting:options.detail||''});
    const button=S.previewSurface({document,label:(labels.open||((kind,title)=>`Open ${kind}: ${title}`))(isDocument?'document':(flow&&options.kind==='folder'||options.kind==='library_folder')?'folder':'context',options.title),content,onActivate:()=>options.onOpen?.()});
    button.classList.add('rg-node-control');button.dataset.nodeId=options.id;
    if(isDocument&&options.versionBadge)button.setAttribute('aria-description',options.versionBadge.text);
    if(flow&&summary)button.setAttribute('aria-description',[options.versionBadge?.text,summary.label,summary.text].filter(Boolean).join(' · '));
    const item={id:options.id,kind:options.kind,title:options.title,detail:options.detail||'',summary:summary||null};
    if(flow&&options.onInspect){button.addEventListener('pointerenter',event=>{if(event.pointerType!=='touch')options.onInspect(item,event);});button.addEventListener('focus',event=>options.onInspect(item,event));}
    if(flow&&options.onInspectEnd){button.addEventListener('pointerleave',event=>options.onInspectEnd(item,event));button.addEventListener('blur',event=>options.onInspectEnd(item,event));}
    const inspect=flow&&options.onShowSummary?S.iconButton({document,symbol:'info',label:(labels.summary||(title=>'Read summary: '+title))(options.title),onClick:event=>options.onShowSummary(item,event)}):null;
    const label=(labels.incoming||(title=>'Show documents referencing '+title))(options.title);
    const incoming=isDocument&&!flow?S.iconButton({document,symbol:'add',label,title:options.canExpandIncoming?label:(labels.allShown||'All referencing documents are already shown'),disabled:!options.canExpandIncoming,onClick:()=>options.onExpandIncoming?.()}):null;
    return wrapper(S.card({document,framed:false,content:button,contextActions:incoming||inspect,...(inspect?{contextActionsVisibility:'coarse'}:{})}));
  }

  // REQ-PAP-357 / DET-PAP-350: a contextual action slot replaces adjacent
  // document details without adding another row or nesting buttons.
  function previewFooter(options={}){
    const S=root.PapyrusSignal,document=options.document||root.document;
    if(!options.details?.nodeType||options.details.parentNode||!options.actions?.classList?.contains('dialog-actions')||options.actions.parentNode)throw new TypeError('previewFooter requires unowned details and a canonical Action Group');
    return S.node('div',{document,className:'preview-footer',content:[S.node('div',{document,className:'preview-footer__details',content:options.details}),S.node('div',{document,className:'preview-footer__actions',content:options.actions})]});
  }

  // REQ-PAP-357 / DET-PAP-350: reusable over-media controls and cached text.
  // The owner can contain another owner; inspection never activates ancestors.
  function previewOverlay(options={}){
    const S=root.PapyrusSignal,document=options.document||root.document,n=(tag,data)=>S.node(tag,{document,...data}),owner=options.owner,summary=options.summary;
    const states=['current','pending','stale','partial','empty','unavailable','failed','disabled','not_configured','ineligible'];
    if(owner?.nodeType!==1)throw new TypeError('previewOverlay owner Element required');
    if(!options.actions?.classList?.contains('dialog-actions')||options.actions.parentNode)throw new TypeError('previewOverlay requires an unowned canonical Action Group');
    if(summary!=null&&(!states.includes(summary.state)||typeof summary.label!=='string'||summary.text!=null&&typeof summary.text!=='string'))throw new TypeError('invalid overlay summary');
    let visibility=options.visibility??'contextual';if(!['contextual','always'].includes(visibility))throw new TypeError('invalid overlay visibility');
    const inset=options.inset??'none';if(!['none','region'].includes(inset))throw new TypeError('invalid overlay inset');
    const actionPlacement=options.actionPlacement??'corner';if(!['corner','center'].includes(actionPlacement))throw new TypeError('invalid overlay action placement');
    if(options.noteKey!=null&&(typeof options.noteKey!=='string'||!options.noteKey.trim()))throw new TypeError('invalid note key');
    if(options.noteAngle!=null&&(!Number.isFinite(options.noteAngle)||Math.abs(options.noteAngle)>5))throw new TypeError('invalid note angle');
    let hash=2166136261;for(const character of String(options.noteKey||owner.id||summary?.text||summary?.label||'preview'))hash=Math.imul(hash^character.codePointAt(0),16777619)>>>0;
    const noteAngle=options.noteAngle??((hash%1001)/100-5);
    const actions=actionPlacement==='center'?S.floatingPanel({document,presentation:'toolbar',role:'group',className:'preview-overlay__actions',content:options.actions}):n('div',{className:'preview-overlay__actions',content:options.actions});
    // REQ-PAP-357 / UT-PAP-655: the note itself supplies the surface; its
    // status is ordinary wrapping text, with no nested Badge or pill.
    const text=summary?n('div',{className:'preview-overlay__summary',attributes:{'aria-hidden':'true'},content:[...(summary.state==='current'?[]:[S.summaryText({document,text:summary.label,presentation:'plain'})]),...(summary.text?[S.summaryText({document,text:summary.text})]:[])]}):null;
    const noteArea=text?n('div',{className:'preview-overlay__note-area',content:text}):null;
    const overlay=n('div',{className:'preview-overlay',attributes:{'data-active':'false','data-visibility':visibility,'data-inset':inset,...(actionPlacement==='center'?{'data-action-placement':actionPlacement}:{}),...(summary?{'data-summary-state':summary.state,'data-note-angle':String(noteAngle)}:{})},content:[actions,noteArea].filter(Boolean)});
    overlay.style.setProperty('--angle-preview-insight',noteAngle+'deg');
    owner.dataset.previewOverlayOwner='true';let destroyed=false,active=false,pointerActive=false,focusActive=false,keyboardInput=null;const listeners=[];
    // REQ-PAP-357 / DET-PAP-350: inscribe every rotated corner in the media budget.
    function layoutNote(){
      if(destroyed||!noteArea||typeof document.defaultView?.getComputedStyle!=='function')return;
      const style=document.defaultView.getComputedStyle(noteArea),width=parseFloat(style.width),height=parseFloat(style.height);if(!(width>0&&height>0))return;
      const radians=Math.abs(noteAngle)*Math.PI/180,c=Math.cos(radians),s=Math.sin(radians),t=Math.min(1,width/(width*c+height*s),height/(height*c+width*s));
      text.style.width=width*t+'px';text.style.maxHeight=height*t+'px';
      const local=document.defaultView.getComputedStyle(text),w=parseFloat(local.width),h=parseFloat(local.height);
      text.style.left=(width-w)/2+'px';text.style.top=(w*s+h*(c-1))/2+'px';
    }
    const observer=noteArea&&document.defaultView?.ResizeObserver?new document.defaultView.ResizeObserver(layoutNote):null;observer?.observe(noteArea);
    if(noteArea){Promise.resolve().then(layoutNote);document.fonts?.ready?.then(layoutNote);}
    function bind(type,callback,settings,target=owner){target.addEventListener(type,callback,settings);listeners.push([target,type,callback,settings]);}
    const owned=target=>{
      // REQ-PAP-357 / DET-PAP-350: a region owns its document plane, while
      // nested framed regions retain their own independent action strips.
      if(inset==='region'&&owner.classList.contains('library-space__scope')){
        let region=target?.closest?.('.library-space__scope');
        while(region?.classList.contains('library-space__scope--direct'))region=region.parentElement?.closest?.('.library-space__scope');
        return region===owner;
      }
      return target?.closest?.('[data-preview-overlay-owner]')===owner;
    };
    function setActive(value){if(destroyed)return false;active=Boolean(value);if(active)layoutNote();overlay.dataset.active=String(active);return true;}
    function setVisibility(value){if(destroyed)return false;if(!['contextual','always'].includes(value))throw new TypeError('invalid overlay visibility');visibility=value;overlay.dataset.visibility=value;return true;}
    const refresh=()=>setActive(pointerActive||focusActive);
    bind('pointerover',event=>{if(event.pointerType!=='touch'){pointerActive=owned(event.target);refresh();}});
    bind('pointerout',event=>{pointerActive=owned(event.relatedTarget);refresh();});
    // REQ-PAP-357 / DET-PAP-350: mouse-operated dialog restoration can inherit
    // :focus-visible. Qualify it with the actual document input origin.
    const keyboardFocus=target=>inset!=='region'||keyboardInput!==false&&(!document.defaultView?.CSS?.supports?.('selector(:focus-visible)')||target?.matches?.(':focus-visible'));
    if(inset==='region'){
      bind('pointerdown',()=>{keyboardInput=false;focusActive=false;refresh();},{capture:true},document);
      bind('keydown',()=>{keyboardInput=true;focusActive=owned(document.activeElement)&&keyboardFocus(document.activeElement);refresh();},{capture:true},document);
    }
    bind('focusin',event=>{focusActive=owned(event.target)&&keyboardFocus(event.target);refresh();});
    bind('focusout',event=>{focusActive=owned(event.relatedTarget)&&keyboardFocus(event.relatedTarget);refresh();});
    function scroll(event,amount){if(destroyed||!text||!(active||visibility==='always'||document.defaultView?.matchMedia?.('(pointer:coarse)').matches)||text.scrollHeight<=text.clientHeight)return;event.preventDefault();event.stopPropagation();text.scrollTop=Math.max(0,Math.min(text.scrollHeight-text.clientHeight,text.scrollTop+amount));}
    // REQ-PAP-357 / DET-PAP-350: note text owns only vertical input inside its
    // painted bounds; the rest of the card still pans the complete library.
    bind('wheel',event=>{
      if(!text||overlay.hidden||!owned(event.target)||event.ctrlKey||event.metaKey||event.deltaX||!event.deltaY)return;
      const bounds=text.getBoundingClientRect();
      if(event.clientX>=bounds.left&&event.clientX<=bounds.right&&event.clientY>=bounds.top&&event.clientY<=bounds.bottom)scroll(event,event.deltaY);
    },{passive:false});
    bind('keydown',event=>{if(event.target?.closest?.('.preview-overlay__actions'))return;const amount={PageDown:text?.clientHeight,PageUp:-text?.clientHeight,Home:-Infinity,End:Infinity}[event.key];if(amount!==undefined)scroll(event,amount);});
    let touchY=null,touchOrigin=null,touchScrolled=false;
    bind('touchstart',event=>{touchScrolled=false;touchY=text&&event.touches.length===1?event.touches[0].clientY:null;touchOrigin=touchY;},{passive:true});
    bind('touchmove',event=>{
      if(event.touches.length!==1){touchY=null;return;}if(touchY==null)return;
      const y=event.touches[0].clientY,threshold=parseFloat(document.defaultView?.getComputedStyle(overlay).getPropertyValue('--measure-insight-drag-threshold'))||5;
      if(!touchScrolled&&Math.abs(y-touchOrigin)<threshold)return;scroll(event,touchY-y);touchScrolled=touchScrolled||event.defaultPrevented;touchY=y;
    },{passive:false});
    bind('touchend',()=>{touchY=null;});bind('touchcancel',()=>{touchY=null;touchScrolled=false;});
    bind('click',event=>{if(touchScrolled){touchScrolled=false;event.preventDefault();event.stopPropagation();}},{capture:true});
    // REQ-PAP-357 / DET-PAP-350 (issue #1734): a centered strip with nothing
    // usable is not shown. A busy group keeps it, its buttons shown disabled.
    const emptyStrip=()=>{const busy=options.actions.getAttribute('aria-busy')==='true';return options.actions.hidden||![...options.actions.querySelectorAll('button')].some(button=>!button.hidden&&(busy||!button.disabled));};
    function fit({width,height}){
      if(!Number.isFinite(width)||!Number.isFinite(height)||width<0||height<0)throw new TypeError('invalid overlay bounds');if(destroyed)return false;
      // Complete controls are admitted together; no truncated hit target.
      overlay.hidden=false;const empty=actionPlacement==='center'&&emptyStrip();actions.hidden=empty;const box=empty?{width:0,height:0}:actions.getBoundingClientRect(),topInset=inset==='region'?(parseFloat(document.defaultView?.getComputedStyle?.(overlay).getPropertyValue('--space-library-region-inset'))||4):0;
      // REQ-PAP-357 / DET-PAP-350: a centered strip uses its whole content
      // owner, while the mounted media host alone bounds the cached note.
      const ownerWidth=actionPlacement==='center'?owner.getBoundingClientRect().width:0,actionWidth=ownerWidth>0?ownerWidth:width;
      overlay.hidden=box.width>actionWidth||box.height+topInset>height;overlay.dataset.fits=String(!overlay.hidden);overlay.style.setProperty('--measure-preview-overlay-actions-block',box.height+'px');layoutNote();return !overlay.hidden;
    }
    const actionObserver=actionPlacement==='center'&&document.defaultView?.ResizeObserver?new document.defaultView.ResizeObserver(()=>{const box=owner.getBoundingClientRect();fit({width:box.width,height:box.height});}):null;actionObserver?.observe(owner);
    if(actionPlacement==='center'){actions.hidden=emptyStrip();if(actions.hidden)overlay.style.setProperty('--measure-preview-overlay-actions-block','0px');}
    overlay.controller={setActive,setVisibility,fit,destroy(){if(destroyed)return;destroyed=true;observer?.disconnect();actionObserver?.disconnect();listeners.forEach(([target,type,callback,settings])=>target.removeEventListener(type,callback,settings));}};
    return overlay;
  }

  function actionablePreview(options){
    const S=root.PapyrusSignal,document=options.document||root.document,n=(tag,data)=>S.node(tag,{document,...data}),labels=options.labels||{};
    const over=options.actionPresentation==='overlay',readOnly=options.readOnly===true,centered=options.actionPlacement==='center';let archived=options.archived,selected=Boolean(options.selected);
    const item={id:options.id,kind:'document',title:options.title,detail:options.detail||'',summary:options.summary||null,...(over?{archived}:{})};let destroyed=false,touch=false,available=true;
    const frame=n('iframe',{className:'rg-mini-frame',attributes:{sandbox:'',tabindex:'-1',title:options.title+' miniature preview','aria-hidden':'true'}});
    const policy='<meta http-equiv="Content-Security-Policy" content="default-src &apos;none&apos;; style-src &apos;unsafe-inline&apos;; img-src data: blob:; font-src data:; base-uri &apos;none&apos;; form-action &apos;none&apos;">';
    const image=n('img',{className:'rg-mini-image',attributes:{alt:'','aria-hidden':'true',decoding:'async'}});image.hidden=true;
    const status=n('div',{className:'rg-preview-status'});
    const frameLoading=n('div',{className:'rg-preview-loading',attributes:{hidden:''}});
    const browserFrameLoad=typeof document.defaultView?.HTMLIFrameElement==='function'&&frame instanceof document.defaultView.HTMLIFrameElement;
    const onFrameLoad=()=>{if(destroyed)return;frameLoading.hidden=true;frameLoading.replaceChildren();};
    frame.addEventListener('load',onFrameLoad);
    let previewState=null;
    const open=()=>{if(!destroyed&&available)options.onOpen?.();};
    const fixture=options.previewContent?n('div',{className:'rg-preview-content',content:options.previewContent}):null;
    const media=S.previewSurface({document,intent:'open',label:(labels.open||((_kind,title)=>'Open document: '+title))('document',item.title),content:n('div',{className:'rg-mini',content:[frame,image,status,frameLoading,fixture].filter(Boolean)}),onActivate:open});media.classList.add('rg-node-control');media.dataset.nodeId=item.id;
    const describe=()=>media.setAttribute('aria-description',[options.current?.label,options.activity?.text,item.detail,over&&archived?(labels.archived||'Archived'):null,options.versionBadge?.text,item.summary?.label,item.summary?.text].filter(Boolean).join(' · '));describe();
    const path=options.path==null?null:n('div',{className:'rg-preview-path',text:options.path,attributes:{'data-document-path':options.path}});
    const caption=centered?S.card({document,framed:false,className:'rg-preview-caption',title:options.titleNode?undefined:item.title,titleNode:options.titleNode,supporting:[...(options.supporting==null?[]:Array.isArray(options.supporting)?options.supporting:[options.supporting]),...(path?[path]:[])]}):null;
    const detail=centered?caption:S.previewSurface({document,intent:'open',label:'Open document: '+item.title,content:S.card({document,framed:false,contentOrder:'preview',title:item.title,supporting:item.detail}),onActivate:open});if(!centered){detail.tabIndex=-1;detail.setAttribute('aria-hidden','true');}
    const allowed=key=>!readOnly&&typeof options.actions?.[key]==='function';
    const invoke=(key,applicable,event)=>{if(!destroyed&&available&&allowed(key)&&applicable())options.actions[key](over?{...item,summary:item.summary?{...item.summary}:null}:item,event);};
    const label=(key,generic,legacy)=>typeof labels[key]==='function'?labels[key](item.title):labels[key]|| (centered?generic:legacy(item.title));
    const remove=!readOnly&&(!centered||allowed('onDelete'))?S.iconButton({document,symbol:'delete',tooltip:over,label:label('delete','Delete',title=>'Delete document: '+title),onClick:event=>invoke('onDelete',()=>!over||archived,event)}):null;
    const copy=allowed('onTransfer')?S.iconButton({document,symbol:'content_copy',tooltip:over,label:label('transfer','Copy to identity',title=>'Copy to another identity: '+title),onClick:event=>invoke('onTransfer',()=>!over||!archived,event)}):null;
    const move=centered&&allowed('onMove')?S.iconButton({document,symbol:'drive_file_move',tooltip:true,label:label('move','Move',()=>''),onClick:event=>invoke('onMove',()=>true,event)}):null;
    // REQ-PAP-392 (issue #1488): hand the document over to another identity.
    const moveToIdentity=centered&&allowed('onMoveToIdentity')?S.iconButton({document,symbol:'switch_account',tooltip:true,label:label('moveToIdentity','Move to another identity…',()=>''),onClick:event=>invoke('onMoveToIdentity',()=>true,event)}):null;
    const graph=centered&&allowed('onGraph')?S.iconButton({document,symbol:'hub',tooltip:true,label:label('graph','Graph',()=>''),onClick:event=>invoke('onGraph',()=>true,event)}):null;
    const selectLabel=active=>active?label('deselect','Remove from selection',()=>''):label('select','Select for Library chat',()=>'');
    const selectAction=centered&&allowed('onSelect')?S.iconButton({document,symbol:selected?'check_circle':'radio_button_unchecked',variant:selected?'primary':'quiet',tooltip:true,label:selectLabel(selected),attributes:{'aria-pressed':String(selected),'data-library-card-select':item.id},onClick:event=>invoke('onSelect',()=>true,event)}):null;
    const archive=over&&!readOnly&&(!centered||allowed('onArchive'))?S.iconButton({document,symbol:'archive',tooltip:over,label:label('archive','Archive',title=>'Archive document: '+title),onClick:event=>invoke('onArchive',()=>!archived,event)}):null;
    const unarchive=over&&!readOnly&&(!centered||allowed('onUnarchive'))?S.iconButton({document,symbol:'unarchive',tooltip:over,label:label('unarchive','Unarchive',title=>'Unarchive document: '+title),onClick:event=>invoke('onUnarchive',()=>archived,event)}):null;
    const entryMode=centered&&['onOpenEntry','onReveal','onClose'].some(key=>allowed(key));
    const openEntry=entryMode&&allowed('onOpenEntry')?S.iconButton({document,symbol:'chevron_right',tooltip:true,label:label('openEntry','Open',()=>''),attributes:{'data-entry-action':'open'},onClick:event=>invoke('onOpenEntry',()=>true,event)}):null;
    const reveal=entryMode&&allowed('onReveal')?S.iconButton({document,symbol:'folder',tooltip:true,label:label('reveal','Show in my library',()=>''),attributes:{'data-entry-action':'reveal'},onClick:event=>invoke('onReveal',()=>true,event)}):null;
    const closeEntry=entryMode&&allowed('onClose')?S.iconButton({document,symbol:'close',tooltip:true,label:label('close','Close',()=>''),attributes:{'data-entry-action':'close'},onClick:event=>invoke('onClose',()=>true,event)}):null;
    const footer=over?n('div',{className:'preview-footer',content:detail}):previewFooter({document,details:detail,actions:S.actionGroup({document,actions:[remove,copy]})});
    const info=!over&&options.onShowSummary?S.iconButton({document,symbol:'info',label:(labels.summary||(title=>'Read summary: '+title))(item.title),onClick:event=>{if(!destroyed&&available)options.onShowSummary(item,event);}}):null;
    const mediaRegion=over?n('div',{className:'rg-preview-media',content:media}):media;
    const selectedBadge=selectAction?n('div',{className:'rg-preview-selected',attributes:{'data-document-selected-badge':'true'}}):null;
    const renderSelectedBadge=()=>{if(selectedBadge){selectedBadge.hidden=!selected;selectedBadge.replaceChildren(...(selected?[S.badge({document,text:labels.selected||'Selected',variant:'info'})]:[]));}};
    if(selectedBadge){renderSelectedBadge();mediaRegion.append(selectedBadge);}
    const archiveNote=centered?n('span',{className:'rg-preview-archive-note',text:labels.archived||'Archived',attributes:{'data-document-archive-note':'true'}}):null;if(archiveNote)mediaRegion.append(archiveNote);
    if(options.activity)mediaRegion.append(n('div',{className:'rg-preview-activity',attributes:{'data-activity-variant':options.activity.variant},content:S.badge({document,text:options.activity.text,variant:options.activity.variant})}));
    if(options.current)mediaRegion.append(n('div',{className:'rg-preview-current',content:S.badge({document,text:options.current.label,variant:'outline'})}));
    const tile=S.card({document,...(centered?{surface:'raised'}:{}),contentOrder:'preview',content:[mediaRegion,footer],contextActions:info,contextActionsVisibility:'coarse'});
    const preview=n('div',{className:'rg-node rg-node--flow rg-node--actionable'+(over?' rg-node--overlay':'')+(centered?' rg-node--content-card':''),content:tile});if(selectAction)preview.setAttribute('data-selected',String(selected));if(options.current)preview.dataset.current='true';if(options.activity)preview.dataset.activity=options.activity.variant;if(centered)preview.style.setProperty('--reference-content-inline',(options.size??174)+'px');
    const retry=over&&options.onRetry?S.iconButton({document,symbol:'replay',tooltip:true,label:labels.retry||'Retry',onClick:async event=>{if(destroyed||!available||retry.hidden||retry.disabled)return;retry.disabled=true;try{await options.onRetry(item,event);}finally{if(!destroyed)retry.disabled=false;}}}):null;
    const overlayActions=over?S.actionGroup({document,layout:'toolbar',actions:(entryMode?[retry,openEntry,reveal,closeEntry]:centered?[selectAction,retry,move,moveToIdentity,copy,graph,archive,unarchive,remove]:[retry,archive,copy,unarchive,remove]).filter(Boolean)}):null;
    if(readOnly)overlayActions.hidden=true;
    let overlay=null;
    function paintSummary(){
      const wasActive=overlay?.dataset.active==='true',focused=overlayActions?.contains(document.activeElement)?document.activeElement:null;
      overlay?.controller.destroy();overlay?.remove();
      if(!over||options.summary===false)return;
      // Cached notes replace the overlay while preserving one owned action group.
      overlayActions.remove();
      overlay=previewOverlay({document,owner:preview,noteKey:item.id,actionPlacement:options.actionPlacement,actions:overlayActions,summary:item.summary||{state:'not_configured',label:labels.summaryPending||'Summary pending',text:null}});mediaRegion.append(overlay);
      if(focused)focused.focus();overlay.controller.setActive(wasActive);
    }
    paintSummary();
    const listeners=[];function bind(type,callback){preview.addEventListener(type,callback);listeners.push([type,callback]);}
    bind('pointerdown',event=>{touch=event.pointerType==='touch';});bind('keydown',()=>{touch=false;});
    bind('pointerenter',event=>{if(!over&&!destroyed&&available&&event.pointerType!=='touch')options.onInspect?.(item,{...event,currentTarget:media});});
    bind('focusin',event=>{if(!over&&!destroyed&&available&&!touch&&!preview.contains(event.relatedTarget))options.onInspect?.(item,{...event,currentTarget:media});});
    bind('pointerleave',event=>{if(!over&&!destroyed)options.onInspectEnd?.(item,event);});
    bind('focusout',event=>{if(!over&&!destroyed&&!preview.contains(event.relatedTarget))options.onInspectEnd?.(item,event);});
    function setArchived(value){if(typeof value!=='boolean')throw new TypeError('invalid archive state');if(destroyed)return false;archived=value;item.archived=value;preview.dataset.archived=String(value);if(archive)archive.hidden=value||centered&&!available;if(copy)copy.hidden=value||centered&&!available;if(unarchive)unarchive.hidden=!value||centered&&!available;if(remove)remove.hidden=!value||centered&&!available;if(move)move.hidden=!available;if(graph)graph.hidden=!available;if(archiveNote){if(value)mediaRegion.append(archiveNote);else archiveNote.remove();}if(centered){mediaRegion.dataset.archived=String(value);caption.dataset.archived=String(value);if(overlay&&preview.isConnected){const box=preview.getBoundingClientRect();overlay.controller.fit({width:box.width,height:box.height});}}describe();return true;}
    function setSummary(value){
      if(!value||!['current','pending','stale','partial','empty','unavailable','failed','disabled','not_configured','ineligible'].includes(value.state)||typeof value.label!=='string'||value.text!=null&&typeof value.text!=='string')throw new TypeError('invalid cached preview summary');
      if(destroyed)return false;item.summary={...value};paintSummary();describe();return true;
    }
    function setPreview(value){
      // REQ-PAP-360 / DET-PAP-353: image and HTML occupy one canonical slot.
      const ready=value?.state==='ready',hasHTML=typeof value?.html==='string',hasImage=typeof value?.imageUrl==='string';
      if(!value||!['pending','ready','unavailable'].includes(value.state)||ready&&(hasHTML===hasImage)||hasImage&&!/^(blob:[^\s]+|data:image\/png;base64,[A-Za-z0-9+/=]+)$/.test(value.imageUrl)||value.reason!=null&&typeof value.reason!=='string')throw new TypeError('invalid reference preview state');
      if(destroyed)return false;
      previewState={state:value.state,...(ready?(hasHTML?{html:value.html}:{imageUrl:value.imageUrl}):{}),...(value.reason!=null?{reason:value.reason}:{})};
      if(retry)retry.hidden=value.state!=='unavailable';
      if(centered&&overlay&&preview.isConnected){const box=preview.getBoundingClientRect();overlay.controller.fit({width:box.width,height:box.height});}
      preview.dataset.previewState=value.state;media.setAttribute('aria-busy',String(value.state==='pending'));
      frame.hidden=!ready||!hasHTML;image.hidden=!ready||!hasImage;status.hidden=ready;if(fixture)fixture.hidden=true;
      if(ready&&hasHTML){
        const nextSrcdoc=policy+inertHTML(value.html);
        if(frame.srcdoc!==nextSrcdoc){
          if(browserFrameLoad&&frame.isConnected){
            frameLoading.replaceChildren(S.progress({document,label:labels.loadingPreview||'Loading saved preview'}));
            frameLoading.hidden=false;
          }else{
            frameLoading.hidden=true;
            frameLoading.replaceChildren();
          }
          frame.srcdoc=nextSrcdoc;
        }
      }else{
        frameLoading.hidden=true;
        frameLoading.replaceChildren();
        frame.srcdoc='';
      }
      image.removeAttribute('src');
      if(ready){if(hasImage)image.src=value.imageUrl;status.replaceChildren();}
      else{status.replaceChildren(value.state==='pending'?S.progress({document,label:labels.loadingPreview||'Loading saved preview'}):S.listEmpty({document,title:labels.unavailablePreview||'Preview unavailable',supporting:value.reason||''}));}
      return true;
    }
    function setSelected(value){
      if(typeof value!=='boolean')throw new TypeError('invalid selected state');
      if(destroyed)return false;
      selected=value;
      if(selectAction){
        preview.setAttribute('data-selected',String(selected));
        renderSelectedBadge();
        selectAction.setAttribute('aria-pressed',String(selected));
        selectAction.classList.toggle('icon-btn--primary',selected);
        selectAction.classList.toggle('icon-btn--ghost',!selected);
        const nextLabel=selectLabel(selected);
        selectAction.setAttribute('aria-label',nextLabel);
        selectAction.setAttribute('data-action-tooltip',nextLabel);
        selectAction.replaceChildren(S.materialIcon({document,symbol:selected?'check_circle':'radio_button_unchecked',size:18}));
      }
      return true;
    }
    preview.controller={setPreview,setSummary,...(selectAction?{setSelected}:{}),...(over?{setArchived}:{}),get previewState(){return {...previewState};},get captionTitle(){return options.titleNode||caption?.querySelector('.card__title');},get cardFrame(){return tile;},get media(){return media;},get overlay(){return overlay;},setInspected(value){if(destroyed)return false;preview.dataset.inspected=String(Boolean(value));tile.dataset.previewInspected=String(Boolean(value));return true;},setAvailable(value){if(destroyed)return false;available=Boolean(value);[media,...(centered?[]:[detail]),selectAction,remove,copy,info,archive,unarchive,move,moveToIdentity,graph,retry,openEntry,reveal,closeEntry].filter(Boolean).forEach(control=>{control.disabled=!available;});if(centered)setArchived(archived);return true;},destroy(){if(destroyed)return;destroyed=true;frame.removeEventListener('load',onFrameLoad);overlay?.controller.destroy();listeners.forEach(([type,callback])=>preview.removeEventListener(type,callback));}};
    if(over)setArchived(archived);
    setPreview(options.preview||{state:'ready',html:options.html||''});
    if(fixture&&!options.preview){fixture.hidden=false;frame.hidden=true;image.hidden=true;status.hidden=true;preview.dataset.previewFixture='true';}
    return preview;
  }

  // REQ-PAP-357 / DET-PAP-350: collection anatomy and focus belong to Signal.
  function previewCollection(options={}){
    const S=root.PapyrusSignal,document=options.document||root.document,n=(tag,data)=>S.node(tag,{document,...data});
    const layout=options.layout||'grid',transition=options.transition||'none',presentation=options.presentation||'standalone';
    if(!['shelf','grid','column'].includes(layout))throw new TypeError('unsupported preview collection layout');
    if(!['none','forward','back'].includes(transition))throw new TypeError('unsupported preview collection transition');
    if(!['standalone','embedded'].includes(presentation))throw new TypeError('unsupported preview collection presentation');
    if(!options.title||!Array.isArray(options.items)||options.items.some(item=>!item?.classList?.contains('rg-node--flow')))throw new TypeError('previewCollection requires a title and canonical flow previews');
    const ids=options.items.map(item=>item.querySelector('.preview-surface')?.dataset.nodeId);
    if(ids.some(id=>!id)||new Set(ids).size!==ids.length)throw new TypeError('preview collection IDs must be unique');
    const track=n('div',{className:'preview-collection__track',content:options.items});
    const cues=layout==='shelf'?[-1,1].map(direction=>S.iconButton({document,className:'preview-collection__cue',symbol:direction<0?'chevron_left':'chevron_right',label:direction<0?(options.labels?.previous||'Previous previews'):(options.labels?.next||'Next previews'),onClick:()=>{const amount=track.clientWidth*direction;if(track.scrollBy)track.scrollBy({left:amount,behavior:root.matchMedia?.('(prefers-reduced-motion: reduce)').matches?'auto':'smooth'});else track.scrollLeft=(track.scrollLeft||0)+amount;}})):[];
    const header=S.pageHeader({document,heading:n('h2',{className:'heading',text:options.title}),actions:S.actionGroup({document,actions:[...(options.actions||[]),...cues]})});
    const embeddedActions=cues.length||(options.actions||[]).length;
    const collection=n('section',{className:'preview-collection preview-collection--'+layout+(presentation==='embedded'?' preview-collection--embedded':''),attributes:{'aria-label':options.title,'data-transition':transition},content:presentation==='embedded'?[...(embeddedActions?[header]:[]),track]:[header,track]});
    if(presentation==='embedded'&&embeddedActions)header.querySelector('.heading').hidden=true;
    function updateCues(){const maximum=Math.max(0,(track.scrollWidth||0)-(track.clientWidth||0));cues.forEach((cue,index)=>{cue.hidden=maximum<=1;cue.disabled=maximum<=1||(index===0?(track.scrollLeft||0)<=1:(track.scrollLeft||0)>=maximum-1);});}
    function key(event){
      const buttons=options.items.map(item=>item.querySelector('.preview-surface'));const index=buttons.indexOf(event.target);if(index<0)return;
      let stride=1;if(layout==='grid'&&buttons[0].getBoundingClientRect){const top=buttons[0].getBoundingClientRect().top;stride=Math.max(1,buttons.filter(button=>Math.abs(button.getBoundingClientRect().top-top)<1).length);}
      const rtl=document.defaultView?.getComputedStyle?.(track).direction==='rtl';
      const horizontal=rtl?{'ArrowLeft':1,'ArrowRight':-1}:{'ArrowLeft':-1,'ArrowRight':1};
      const changes=layout==='column'?{'ArrowUp':-1,'ArrowDown':1}:layout==='shelf'?horizontal:{...horizontal,'ArrowUp':-stride,'ArrowDown':stride};
      let next;if(event.key==='Home')next=0;else if(event.key==='End')next=buttons.length-1;else if(event.key in changes)next=Math.max(0,Math.min(buttons.length-1,index+changes[event.key]));else return;
      event.preventDefault();buttons[next]?.focus({preventScroll:true});buttons[next]?.scrollIntoView?.({block:'nearest',inline:'nearest',behavior:'auto'});
    }
    track.addEventListener('keydown',key);track.addEventListener('scroll',updateCues);
    const observer=root.ResizeObserver?new root.ResizeObserver(updateCues):null;observer?.observe(track);updateCues();root.requestAnimationFrame?.(updateCues);
    collection.controller={track,update:updateCues,destroy(){observer?.disconnect();track.removeEventListener('keydown',key);track.removeEventListener('scroll',updateCues);}};
    return collection;
  }

  // REQ-PAP-357 / DET-PAP-350: hierarchy is visible containment, with scope-owned entry/return.
  function previewRegion(options={}) {
    const S=root.PapyrusSignal,document=options.document||root.document,n=(tag,data)=>S.node(tag,{document,...data});
    const scope=options.scope,presentation=options.presentation||'expanded',transition=options.transition||'none',labels=options.labels||{},items=options.items||[],children=options.children||[];
    if(!scope?.id||!scope.title||!Number.isInteger(scope.count)||scope.count<0||!Number.isInteger(scope.directCount)||scope.directCount<0||scope.directCount>scope.count)throw new TypeError('previewRegion requires a scope with non-negative direct/recursive counts');
    if(!['root','overview','expanded','closed','ancestor'].includes(presentation)||!['none','forward','back'].includes(transition))throw new TypeError('unsupported preview region presentation or transition');
    if(!Array.isArray(items)||items.some(item=>!item?.classList?.contains('rg-node--flow')||!item.querySelector('.rg-mini'))||items.length>scope.directCount)throw new TypeError('previewRegion requires bounded canonical document previews');
    if(!Array.isArray(children)||children.some(child=>!child?.classList?.contains('preview-region')||child.parentNode?.closest?.('.preview-region')))throw new TypeError('previewRegion requires unowned canonical child regions');
    const ids=[...items.map(item=>item.querySelector('.preview-surface')?.dataset.nodeId),...children.map(child=>child.dataset.scopeId)];
    if(ids.some(id=>!id||id===scope.id)||new Set(ids).size!==ids.length)throw new TypeError('preview region child IDs must be unique and distinct from its scope');
    if((['closed','ancestor'].includes(presentation)&&items.length)||(presentation==='closed'&&children.length)||(presentation==='ancestor'&&children.length!==1))throw new TypeError('invalid closed or ancestor region contents');
    if(options.onOverview!=null&&(!['root','ancestor'].includes(presentation)||typeof options.onOverview!=='function'))throw new TypeError('overview navigation requires a root or ancestor callback');
    let destroyed=false,collection=null,header=null,heading=null,headingTarget=null;const listeners=[];
    const body=n('div',{className:'preview-region__body'});
    if(presentation!=='root'){
      const ancestor=presentation==='ancestor',entry=ancestor?(labels.returnTo||((title)=>'Return to folder: '+title)):(labels.open||((title)=>'Open folder: '+title));
      heading=options.onOpen?S.navigationHeading({document,title:scope.title,href:scope.href,label:entry(scope.title),attributes:{'data-folder-id':scope.id},onNavigate:event=>{if(!destroyed)options.onOpen(scope,event);}}):n('h2',{className:'heading',text:scope.title});
      headingTarget=heading.controller?.link||heading;
      headingTarget.setAttribute('aria-description',(labels.description||((value)=>`${value.directCount} direct documents; ${value.count} documents including subfolders`))(scope));
      const count=ancestor?null:S.badge({document,text:(labels.showing||((shown,total)=>`${shown} of ${total}`))(items.length,scope.directCount),variant:'outline'});
      const summary=!ancestor&&options.onShowSummary?S.iconButton({document,symbol:'info',label:(labels.summary||((title)=>'Read summary: '+title))(scope.title),onClick:event=>{if(!destroyed)options.onShowSummary(scope,event);}}):null;
      header=S.pageHeader({document,heading,extra:count,actions:summary?S.actionGroup({document,actions:[summary]}):null});
      let touchFocus=false;
      const bind=(type,callback)=>{const fn=event=>{if(!destroyed&&!(type==='pointerenter'&&event.pointerType==='touch')&&!(type==='focus'&&touchFocus))callback(scope,event);};headingTarget.addEventListener(type,fn);listeners.push([type,fn]);};
      if(!ancestor&&options.onInspect){
        // Touch focus precedes Chromium's synthetic click; inspection must not move its hit target.
        bind('pointerdown',(_scope,event)=>{touchFocus=event.pointerType==='touch';});
        bind('keydown',()=>{touchFocus=false;});bind('blur',()=>{touchFocus=false;});
        bind('pointerenter',options.onInspect);bind('focus',options.onInspect);
      }
      if(!ancestor&&options.onInspectEnd){bind('pointerleave',options.onInspectEnd);bind('blur',options.onInspectEnd);}
    }
    const childSlot=children.length?n('div',{className:'preview-region__children',content:children}):null;
    if(items.length){collection=S.previewCollection({document,title:scope.title,layout:'grid',presentation:'embedded',items});}
    const caption=presentation==='root'?n('p',{className:'caption',text:(labels.direct||((value)=>value+' documents in Library'))(scope.directCount)}):null;
    const empty=presentation==='expanded'&&scope.count===0&&!items.length&&!children.length?S.listEmpty({document,title:labels.empty||'No saved documents',supporting:labels.emptyDetail||'This folder is empty.'}):null;
    body.append(...(presentation==='root'?[childSlot,caption,collection]:[collection,caption,childSlot,empty]).filter(Boolean));body.hidden=presentation==='closed';
    const region=n('section',{className:'preview-region preview-region--'+presentation,attributes:{'aria-label':scope.title,'data-scope-id':scope.id,'data-presentation':presentation,'data-transition':transition},content:[header,body].filter(Boolean)});
    const zoom=event=>{if(!destroyed)options.onOverview?.(scope,event);};
    const key=event=>{if(event.key==='-'&&!event.target.closest?.('input,textarea,select,[contenteditable]')){event.preventDefault();zoom(event);}};
    const wheel=event=>{if((event.ctrlKey||event.metaKey)&&event.deltaY>0){event.preventDefault();zoom(event);}};
    if(options.onOverview){
      region.append(n('div',{className:'preview-region__navigation',content:S.actionGroup({document,actions:[S.iconButton({document,symbol:'remove',label:labels.overview||'View entire library',attributes:{'data-overview-id':scope.id},onClick:zoom})]})}));
      region.addEventListener('keydown',key);region.addEventListener('wheel',wheel,{passive:false});
    }
    region.controller={collection,header,body,presentation,destroy(){if(destroyed)return;destroyed=true;listeners.forEach(([type,fn])=>headingTarget.removeEventListener(type,fn));if(options.onOverview){region.removeEventListener('keydown',key);region.removeEventListener('wheel',wheel);}heading?.controller?.destroy();collection?.controller.destroy();children.forEach(child=>child.controller.destroy());}};
    return region;
  }

  // REQ-PAP-357 / DET-PAP-350: count-weighted whole-library semantic overview.
  function previewMap(options={}) {
    const S=root.PapyrusSignal,document=options.document||root.document,n=(tag,data)=>S.node(tag,{document,...data});
    const fit=options.fit??'standalone',labels=options.labels||{},ids=new Set(),objects=new Set(),records=[];
    if(!['standalone','container'].includes(fit))throw new TypeError('unsupported preview map fit');
    function validate(value,parentId=null){
      if(!value||objects.has(value))throw new TypeError('previewMap requires an acyclic tree');objects.add(value);
      const scope=value.scope,items=value.items??[],children=value.children??[];
      if(typeof scope?.id!=='string'||!scope.id.trim()||typeof scope.title!=='string'||!scope.title.trim()||!Number.isInteger(scope.count)||scope.count<0||!Number.isInteger(scope.directCount)||scope.directCount<0||scope.directCount>scope.count)throw new TypeError('invalid preview map counts or scope');
      if(ids.has(scope.id))throw new TypeError('preview map IDs must be globally unique');ids.add(scope.id);
      S.navigationHeading({document,title:scope.title,href:scope.href}).controller.destroy();
      if(!Array.isArray(items)||items.length>scope.directCount||items.some(item=>!item?.classList?.contains('rg-node--flow')||!item.querySelector('.rg-mini')||item.parentNode))throw new TypeError('previewMap requires unowned bounded document previews');
      for(const item of items){const id=item.querySelector('.preview-surface')?.dataset.nodeId;if(!id||ids.has(id))throw new TypeError('preview map IDs must be globally unique');ids.add(id);}
      if(!Array.isArray(children))throw new TypeError('previewMap children must be an array');
      const record={scope,parentId,items,children:[],shown:items.length};records.push(record);
      record.children=children.map(child=>validate(child,scope.id));
      if(scope.directCount+record.children.reduce((sum,child)=>sum+child.scope.count,0)!==scope.count)throw new TypeError('preview map direct/child counts must reconcile');
      record.shown+=record.children.reduce((sum,child)=>sum+child.shown,0);return record;
    }
    const tree=validate(options.tree);let destroyed=false,state={width:0,height:0,scopes:[],documents:[]};
    const listeners=[],headingOwners=[],targets=new Map();
    function bind(target,type,callback,settings){target.addEventListener(type,callback,settings);listeners.push([target,type,callback,settings]);}
    function header(record,direct=false){
      const scope=record.scope,title=direct?(labels.direct||'Library documents'):scope.title;
      const heading=S.navigationHeading({document,title,href:scope.href,label:direct?(labels.openDirect||'Open library documents'):(labels.open||((title)=>'Open folder: '+title))(title),attributes:{'data-folder-id':scope.id,title:scope.title},onNavigate:options.onOpen?event=>{if(!destroyed)options.onOpen(scope,event);}:null});
      headingOwners.push(heading);targets.set(scope.id,heading.controller.link);
      const link=heading.controller.link;link.setAttribute('aria-description',direct?scope.directCount+' direct documents':scope.directCount+' direct documents; '+scope.count+' documents including subfolders');
      let touchFocus=false;
      if(!direct&&options.onInspect){
        bind(link,'pointerdown',event=>{touchFocus=event.pointerType==='touch';});bind(link,'keydown',()=>{touchFocus=false;});bind(link,'blur',()=>{touchFocus=false;});
        bind(link,'pointerenter',event=>{if(!destroyed&&event.pointerType!=='touch')options.onInspect(scope,event);});bind(link,'focus',event=>{if(!destroyed&&!touchFocus)options.onInspect(scope,event);});
      }
      if(!direct&&options.onInspectEnd)for(const type of ['pointerleave','blur'])bind(link,type,event=>{if(!destroyed)options.onInspectEnd(scope,event);});
      const shown=direct?record.items.length:record.shown,total=direct?scope.directCount:scope.count;
      const summary=!direct&&options.onShowSummary?S.iconButton({document,symbol:'info',label:(labels.summary||((title)=>'Read summary: '+title))(title),onClick:event=>{if(!destroyed)options.onShowSummary(scope,event);}}):null;
      return S.pageHeader({document,heading,extra:S.badge({document,text:(labels.showing||((x,n)=>`${x} of ${n}`))(shown,total),variant:'outline'}),actions:summary?S.actionGroup({document,actions:[summary]}):null});
    }
    function mount(record,isRoot=false){
      const empty=record.scope.count===0;
      const frame=n('section',{className:'preview-map__scope'+(isRoot?' preview-map__scope--root':'')+(empty&&!isRoot?' preview-map__scope--empty':''),attributes:{'data-scope-id':record.scope.id,'aria-label':record.scope.title}});
      const emptyChildren=record.children.filter(child=>child.scope.count===0).map(child=>mount(child));
      record.labels=n('div',{className:'preview-map__labels',content:[...(!isRoot?[header(record)]:[]),...(emptyChildren.length?[n('div',{className:'preview-map__empty-entries',content:emptyChildren})]:[])]});
      record.body=n('div',{className:'preview-map__body'});record.frame=frame;record.branches=[];
      if(record.scope.directCount){
        record.direct=n('div',{className:'preview-map__documents'+(isRoot?'':' preview-map__documents--embedded')});
        record.directLabels=isRoot?n('div',{className:'preview-map__labels',content:header(record,true)}):null;
        record.directBody=n('div',{className:'preview-map__document-plane'});
        for(const item of record.items){item.classList.add('preview-map__document');record.directBody.append(item);targets.set(item.querySelector('.preview-surface').dataset.nodeId,item.querySelector('.preview-surface'));}
        record.direct.append(...[record.directLabels,record.directBody].filter(Boolean));
        const allocation=n('div',{className:'preview-map__allocation',attributes:{'data-map-allocation':record.scope.id+'/documents','data-parent-id':record.scope.id,'data-kind':'documents','data-count':record.scope.directCount},content:record.direct});
        record.branches.push({count:record.scope.directCount,allocation,direct:true});record.body.append(allocation);
      }
      for(const child of record.children.filter(child=>child.scope.count>0)){
        const allocation=n('div',{className:'preview-map__allocation',attributes:{'data-map-allocation':child.scope.id,'data-parent-id':record.scope.id,'data-kind':'folder','data-count':child.scope.count},content:mount(child)});
        record.branches.push({count:child.scope.count,allocation,child});record.body.append(allocation);
      }
      if(isRoot&&empty)record.body.append(S.listEmpty({document,title:labels.empty||'No saved documents',supporting:labels.emptyDetail||'Empty folders remain available above.'}));
      frame.append(record.labels,record.body);return frame;
    }
    const map=n('section',{className:'preview-map preview-map--'+fit,attributes:{'aria-label':labels.region||'Whole library overview',tabindex:'0','data-total':tree.scope.count},content:mount(tree,true)});
    if(!targets.has(tree.scope.id))targets.set(tree.scope.id,map);
    const zoom=options.onZoomIn?S.iconButton({document,symbol:'add',tooltip:true,label:labels.zoomIn||'Return to readable view',onClick:event=>{if(!destroyed)options.onZoomIn(event);}}):null;
    if(zoom)map.append(n('div',{className:'preview-map__navigation',content:S.actionGroup({document,actions:[zoom]})}));
    function token(name,fallback){return parseFloat((document.defaultView||root).getComputedStyle?.(map).getPropertyValue(name))||fallback;}
    function place(element,box){for(const key of ['x','y','width','height'])element.style[key==='x'?'left':key==='y'?'top':key]=box[key]+'px';}
    function partition(branches,box){
      if(!branches.length)return [];
      if(branches.length===1)return [{branch:branches[0],box}];
      const total=branches.reduce((sum,branch)=>sum+branch.count,0);let prefix=0,best=Infinity,index=1,weight=0;
      for(let i=1;i<branches.length;i++){prefix+=branches[i-1].count;const distance=Math.abs(total/2-prefix);if(distance<best){best=distance;index=i;weight=prefix;}}
      const first={...box},second={...box},fraction=weight/total;
      if(box.width>=box.height){first.width=box.width*fraction;second.x+=first.width;second.width-=first.width;}else{first.height=box.height*fraction;second.y+=first.height;second.height-=first.height;}
      return [...partition(branches.slice(0,index),first),...partition(branches.slice(index),second)];
    }
    function layout(size){
      if(!size||!Number.isFinite(size.width)||!Number.isFinite(size.height)||size.width<=0||size.height<=0)throw new TypeError('preview map dimensions must be positive and finite');
      if(destroyed)return;
      const inset=token('--space-related',8),edge=token('--stroke-structural',1),gutter=token('--space-related',8),gap=token('--space-related',8);
      const next={width:size.width,height:size.height,scopes:[],documents:[]};
      function labelsHeight(layer,width,height){
        if(!layer||!layer.children.length)return 0;
        let scale=Math.max(0,Math.min(1,width/token('--measure-preview-map-label-inline',160)));
        layer.style.width=Math.max(token('--measure-preview-map-label-inline',160),width)+'px';
        const natural=layer.offsetHeight||layer.children.length*28;
        scale=Math.min(scale,Math.max(0,height)*token('--preview-map-label-block-share',.4)/natural);
        layer.style.width=(scale>0?width/scale:token('--measure-preview-map-label-inline',160))+'px';layer.style.transform='scale('+scale+')';
        return (layer.offsetHeight||layer.children.length*28)*scale;
      }
      function documents(record,box,origin){
        const padding=record.directLabels?inset+edge:0,border=record.directLabels?edge:0;
        const inner={x:padding,y:padding,width:Math.max(0,box.width-gutter-2*padding),height:Math.max(0,box.height-gutter-2*padding)};
        const height=labelsHeight(record.directLabels,inner.width,inner.height);if(height){inner.y+=height+gap;inner.height=Math.max(0,inner.height-height-gap);}
        if(record.directLabels){record.directLabels.style.left=inset+'px';record.directLabels.style.top=inset+'px';}
        place(record.directBody,{...inner,x:inner.x-border,y:inner.y-border});
        const items=record.items;if(!items.length)return;
        const heightOf=item=>{const prior=Number(item.style.transform?.match(/scale\(([^)]+)\)/)?.[1]||1),rect=item.getBoundingClientRect?.();return prior>0&&rect?.height>0?rect.height/prior:item.offsetHeight||1;};
        const baseWidth=items[0].offsetWidth||token('--reference-flow-inline',180),baseHeight=Math.max(...items.map(heightOf));let columns=1,scale=0;
        for(let n=1;n<=items.length;n++){const rows=Math.ceil(items.length/n),candidate=Math.max(0,Math.min(1,(inner.width-gap*(n-1))/(n*baseWidth),(inner.height-gap*(rows-1))/(rows*baseHeight)));if(candidate>scale){columns=n;scale=candidate;}}
        items.forEach((item,index)=>{const height=heightOf(item),x=(index%columns)*(baseWidth*scale+gap),y=Math.floor(index/columns)*(baseHeight*scale+gap);item.style.left=x+'px';item.style.top=y+'px';item.style.transform='scale('+scale+')';next.documents.push({id:item.querySelector('.preview-surface').dataset.nodeId,parentId:record.scope.id,x:origin.x+box.x+gutter/2+inner.x+x,y:origin.y+box.y+gutter/2+inner.y+y,width:baseWidth*scale,height:height*scale,scale});});
      }
      function scope(record,box,origin,isRoot=false){
        const empty=record.scope.count===0;
        record.snapshot={id:record.scope.id,parentId:record.parentId,count:record.scope.count,directCount:record.scope.directCount,shown:record.shown,x:origin.x+box.x,y:origin.y+box.y,width:empty?0:box.width,height:empty?0:box.height,empty};
        const padding=isRoot?0:inset+edge,innerWidth=Math.max(0,box.width-2*padding);
        const border=isRoot?0:edge;
        record.labels.style.left=(padding-border)+'px';record.labels.style.top=(padding-border)+'px';const header=labelsHeight(record.labels,innerWidth,box.height-2*padding);
        const body={x:padding,y:padding+(header?header+gap:0),width:innerWidth,height:Math.max(0,box.height-2*padding-(header?header+gap:0))};place(record.body,{...body,x:body.x-border,y:body.y-border});
        for(const child of record.children.filter(child=>child.scope.count===0))zero(child,record.snapshot.x,record.snapshot.y);
        for(const {branch,box:allocation}of partition(record.branches,{x:0,y:0,width:body.width,height:body.height})){
          place(branch.allocation,allocation);const nextOrigin={x:origin.x+box.x+body.x,y:origin.y+box.y+body.y};
          if(branch.direct)documents(record,allocation,nextOrigin);else scope(branch.child,{x:allocation.x+gutter/2,y:allocation.y+gutter/2,width:Math.max(0,allocation.width-gutter),height:Math.max(0,allocation.height-gutter)},nextOrigin);
        }
      }
      function zero(record,x,y){record.snapshot={id:record.scope.id,parentId:record.parentId,count:0,directCount:0,shown:0,x,y,width:0,height:0,empty:true};record.children.forEach(child=>zero(child,x,y));}
      scope(tree,{x:0,y:0,width:size.width,height:size.height},{x:0,y:0},true);
      next.scopes=records.map(record=>({...record.snapshot}));state=next;
    }
    function resize(){if(destroyed)return;const box=map.getBoundingClientRect?.();if(box?.width>0&&box?.height>0)layout({width:box.width,height:box.height});}
    function zoomKey(event){if(destroyed||!options.onZoomIn||event.target.closest?.('input,textarea,select,[contenteditable]'))return;if(['+','=','Escape'].includes(event.key)){event.preventDefault();options.onZoomIn(event);}}
    function wheel(event){if(!destroyed&&options.onZoomIn&&(event.ctrlKey||event.metaKey)&&event.deltaY<0){event.preventDefault();options.onZoomIn(event);}}
    bind(map,'keydown',zoomKey);bind(map,'wheel',wheel,{passive:false});
    const observer=root.ResizeObserver?new root.ResizeObserver(resize):null;observer?.observe(map);(document.defaultView||root).addEventListener?.('resize',resize);root.requestAnimationFrame?.(resize);
    map.controller={layout,snapshot(){return {width:state.width,height:state.height,scopes:state.scopes.map(scope=>({...scope})),documents:state.documents.map(item=>({...item}))};},focusItem(id){if(destroyed||!targets.has(id))return false;targets.get(id).focus({preventScroll:true});return true;},destroy(){if(destroyed)return;destroyed=true;observer?.disconnect();(document.defaultView||root).removeEventListener?.('resize',resize);listeners.forEach(([target,type,callback,settings])=>target.removeEventListener(type,callback,settings));headingOwners.forEach(heading=>heading.controller.destroy());}};
    return map;
  }

  // CONFORMANCE: REQ-PAP-357 / UT-PAP-655; DET-PAP-350 metadata-only navigation.
  function overviewNavigator(options={}) {
    const S=root.PapyrusSignal,document=options.document||root.document,view=document.defaultView||root,n=(tag,data)=>S.node(tag,{document,...data}),labels=options.labels||{};
    if(options.actions!=null&&(!options.actions.classList?.contains('dialog-actions')||options.actions.parentNode))throw new TypeError('Overview Navigator actions must be an unowned Action Group');
    let state=null,destroyed=false,moved=false,drag=null,suppressClick=false,position={x:0,y:0},mapBox=null;
    const listeners=[];
    function bind(target,type,callback){target.addEventListener(type,callback);listeners.push([target,type,callback]);}
    function token(name,fallback){return parseFloat(view.getComputedStyle?.(navigator).getPropertyValue(name))||fallback;}
    const world=n('span',{className:'overview-navigator__world'}),indicator=n('span',{className:'overview-navigator__viewport',attributes:{'aria-hidden':'true'}}),diagram=n('span',{className:'overview-navigator__diagram',content:[world,indicator]});
    const surface=S.previewSurface({document,intent:'open',label:labels.navigate||'Navigate the whole library',content:diagram,onActivate:event=>{if(destroyed||!state||suppressClick)return;const point=pointerPoint(event);publish('focus',point,event);}});
    const handle=S.iconButton({document,symbol:'drag_handle',tooltip:true,label:labels.move||'Move overview navigator',attributes:{'aria-description':'Drag to move the overview. Arrow keys move it; Home returns it to the corner.'}});
    const header=S.pageHeader({document,heading:n('span',{className:'caption',text:labels.title||'Overview'}),actions:S.actionGroup({document,actions:[handle]})});
    const navigator=S.card({document,framed:true,contentOrder:'preview',className:'overview-navigator',attributes:{'aria-label':labels.region||'Whole-library overview'},content:[header,surface],actions:options.actions});navigator.hidden=true;
    function clamp(value,min,max){return Math.max(min,Math.min(Math.max(min,max),value));}
    function snapshot(){return state?{world:{...state.world},camera:{...state.camera},bounds:{...state.bounds},position:{...position},viewport:{...state.viewport},regions:state.regions.map(row=>({...row}))}:null;}
    function validate(value){
      if(!value||!['world','bounds'].every(key=>Number.isFinite(value[key]?.width)&&value[key].width>0&&Number.isFinite(value[key]?.height)&&value[key].height>0)||!Number.isFinite(value.camera?.zoom)||value.camera.zoom<1||!['panX','panY'].every(key=>Number.isFinite(value.camera[key]))||!Array.isArray(value.regions))throw new TypeError('invalid Overview Navigator geometry');
      const ids=new Set();for(const row of value.regions){if(typeof row.id!=='string'||!row.id.trim()||ids.has(row.id)||typeof row.title!=='string'||!row.title.trim()||!Number.isInteger(row.count)||row.count<0||typeof row.match!=='boolean'||!['x','y','width','height'].every(key=>Number.isFinite(row[key])&&row[key]>=0)||row.x+row.width>value.world.width+.01||row.y+row.height>value.world.height+.01||row.count===0&&row.width*row.height!==0)throw new TypeError('invalid Overview Navigator region');ids.add(row.id);}
      const byId=new Map(value.regions.map(row=>[row.id,row]));for(const row of value.regions){if(row.parentId!==null&&!byId.has(row.parentId))throw new TypeError('invalid Overview Navigator parent');const seen=new Set([row.id]);let parent=byId.get(row.parentId);while(parent){if(seen.has(parent.id))throw new TypeError('cyclic Overview Navigator regions');seen.add(parent.id);parent=byId.get(parent.parentId);}}
    }
    function setPosition(next){if(!state||destroyed)return;const inset=token('--space-related',8),box=navigator.getBoundingClientRect?.(),width=box?.width||parseFloat(navigator.style.width),height=box?.height||mapBox.height+token('--measure-overview-chrome-block',82);position={x:clamp(next.x,inset,state.bounds.width-width-inset),y:clamp(next.y,inset,state.bounds.height-height-inset)};navigator.style.left=position.x+'px';navigator.style.top=position.y+'px';}
    function dock(){if(!state)return;moved=false;setPosition({x:state.bounds.width,y:state.bounds.height});}
    function configure(value){
      if(destroyed)return;validate(value);const {world:w,camera:c,bounds:b}=value,x=clamp(-c.panX/c.zoom,0,w.width),y=clamp(-c.panY/c.zoom,0,w.height),right=clamp((b.width-c.panX)/c.zoom,0,w.width),bottom=clamp((b.height-c.panY)/c.zoom,0,w.height);
      state={world:{...w},camera:{...c},bounds:{...b},viewport:{x,y,width:Math.max(0,right-x),height:Math.max(0,bottom-y)},regions:value.regions.map(row=>({...row}))};navigator.hidden=false;
      const inline=Math.min(token('--measure-overview-inline',192),Math.max(token('--measure-overview-min-inline',128),b.width*token('--overview-inline-share',.36))),canvasWidth=Math.max(1,inline-2*(token('--space-related',8)+token('--stroke-structural',1))),canvasHeight=Math.max(1,Math.min(token('--measure-overview-map-block',112),canvasWidth*w.height/w.width,b.height-token('--measure-overview-chrome-block',82)-2*token('--space-related',8))),scale=Math.min(canvasWidth/w.width,canvasHeight/w.height);
      navigator.style.width=inline+'px';diagram.style.height=canvasHeight+'px';mapBox={x:(canvasWidth-w.width*scale)/2,y:(canvasHeight-w.height*scale)/2,width:canvasWidth,height:canvasHeight,scale};world.style.left=mapBox.x+'px';world.style.top=mapBox.y+'px';world.style.width=w.width*scale+'px';world.style.height=w.height*scale+'px';
      const rootId=state.regions.find(row=>row.parentId===null)?.id;world.replaceChildren(...state.regions.filter(row=>row.count>0&&row.width>0&&row.height>0).map(row=>{const element=n('span',{className:'overview-navigator__region',attributes:{'data-region-id':row.id,'data-match':String(row.match),title:row.title+' · '+row.count+' documents'},text:row.parentId===rootId?row.title:''});Object.assign(element.style,{left:row.x*scale+'px',top:row.y*scale+'px',width:row.width*scale+'px',height:row.height*scale+'px'});return element;}));
      for(const [key,val]of Object.entries({left:mapBox.x+state.viewport.x*scale,top:mapBox.y+state.viewport.y*scale,width:state.viewport.width*scale,height:state.viewport.height*scale}))indicator.style[key]=val+'px';indicator.hidden=state.viewport.width===0||state.viewport.height===0;
      surface.setAttribute('aria-description',state.regions.map(row=>row.title+': '+row.count+' documents'+(row.match?', source matches':'')).join('. ')+'. Arrow keys pan; Home shows the whole library.');if(moved)setPosition(position);else dock();
    }
    function regionAt(point){
      // REQ-PAP-357 / DET-PAP-350: coincident single-child allocations retain
      // the most specific region intent; stable order breaks remaining ties.
      const byId=new Map(state.regions.map(row=>[row.id,row]));
      function depth(row){const seen=new Set();let value=0;while(row?.parentId&&!seen.has(row.id)){seen.add(row.id);value++;row=byId.get(row.parentId);}return value;}
      return state.regions.filter(row=>row.count>0&&point.x>=row.x&&point.y>=row.y&&point.x<=row.x+row.width&&point.y<=row.y+row.height).sort((a,b)=>a.width*a.height-b.width*b.height||depth(b)-depth(a))[0]?.id||null;
    }
    function pointerPoint(event){const box=diagram.getBoundingClientRect?.()||{left:0,top:0};return {x:clamp(((Number.isFinite(event.clientX)?event.clientX:box.left+mapBox.width/2)-box.left-mapBox.x)/mapBox.scale,0,state.world.width),y:clamp(((Number.isFinite(event.clientY)?event.clientY:box.top+mapBox.height/2)-box.top-mapBox.y)/mapBox.scale,0,state.world.height)};}
    function publish(mode,point,event){if(destroyed||!state)return;options.onNavigate?.({mode,x:point.x,y:point.y,regionId:regionAt(point)},event);}
    function capture(target,event){try{target.setPointerCapture?.(event.pointerId);}catch{/* In-bounds pointer navigation remains usable when capture is unavailable. */}}
    function down(kind,target,event){if(destroyed||!state||event.button!=null&&event.button!==0)return;event.stopPropagation?.();suppressClick=false;const point=pointerPoint(event),v=state.viewport;drag={kind,id:event.pointerId,start:{x:event.clientX,y:event.clientY},position:{...position},moved,center:{x:(state.bounds.width/2-state.camera.panX)/state.camera.zoom,y:(state.bounds.height/2-state.camera.panY)/state.camera.zoom},offset:{x:0,y:0},changed:false};if(kind==='pan'&&point.x>=v.x&&point.x<=v.x+v.width&&point.y>=v.y&&point.y<=v.y+v.height)drag.offset={x:point.x-drag.center.x,y:point.y-drag.center.y};capture(target,event);}
    function move(event){if(!drag||drag.id!==event.pointerId||destroyed)return;event.preventDefault?.();event.stopPropagation?.();const dx=event.clientX-drag.start.x,dy=event.clientY-drag.start.y;if(Math.hypot(dx,dy)<token('--measure-overview-drag-threshold',5)&&!drag.changed)return;drag.changed=true;suppressClick=true;if(drag.kind==='move'){moved=true;setPosition({x:drag.position.x+dx,y:drag.position.y+dy});}else{const point=pointerPoint(event);publish('pan',{x:point.x-drag.offset.x,y:point.y-drag.offset.y},event);}}
    function cancel(event){if(!drag)return;const previous=drag;drag=null;suppressClick=true;if(previous.kind==='move'){moved=previous.moved;setPosition(previous.position);}else if(previous.changed)publish('pan',previous.center,event);}
    for(const [target,kind]of [[surface,'pan'],[handle,'move']]){bind(target,'pointerdown',event=>down(kind,target,event));bind(target,'pointermove',move);bind(target,'pointerup',event=>{if(drag?.id===event.pointerId){event.stopPropagation?.();drag=null;}});bind(target,'pointercancel',event=>{if(drag?.id===event.pointerId)cancel(event);});}
    bind(document,'keydown',event=>{if(event.key==='Escape'&&drag){event.preventDefault?.();cancel(event);}});
    bind(handle,'keydown',event=>{if(destroyed||!state)return;const delta={ArrowLeft:[-1,0],ArrowRight:[1,0],ArrowUp:[0,-1],ArrowDown:[0,1]}[event.key];if(delta){event.preventDefault();event.stopPropagation();moved=true;setPosition({x:position.x+delta[0]*token('--space-content',16),y:position.y+delta[1]*token('--space-content',16)});}else if(event.key==='Home'){event.preventDefault();event.stopPropagation();dock();}});
    bind(surface,'keydown',event=>{if(destroyed||!state)return;const delta={ArrowLeft:[-1,0],ArrowRight:[1,0],ArrowUp:[0,-1],ArrowDown:[0,1]}[event.key];if(delta){event.preventDefault();event.stopPropagation();const c=state.camera,step=token('--overview-navigation-step',.2);publish('pan',{x:clamp((state.bounds.width/2-c.panX)/c.zoom+delta[0]*state.bounds.width/c.zoom*step,0,state.world.width),y:clamp((state.bounds.height/2-c.panY)/c.zoom+delta[1]*state.bounds.height/c.zoom*step,0,state.world.height)},event);}else if(event.key==='Home'){event.preventDefault();event.stopPropagation();publish('fit',{x:state.world.width/2,y:state.world.height/2},event);}});
    navigator.controller={configure,snapshot,destroy(){if(destroyed)return;destroyed=true;drag=null;listeners.forEach(([target,type,callback])=>target.removeEventListener(type,callback));surface.disabled=true;handle.disabled=true;}};return navigator;
  }

  // REQ-PAP-357 / DET-PAP-350: a low-detail area names its contents rather
  // than presenting anonymous empty frames. Metadata is text, never an action.
  function regionContents(options={}){
    const S=root.PapyrusSignal,document=options.document||root.document,n=(tag,data)=>S.node(tag,{document,...data});
    const folders=options.folders,documentCount=options.documentCount,presentation=options.presentation??'full',labels=options.labels||{},ids=new Set();
    if(!Array.isArray(folders)||!Number.isInteger(documentCount)||documentCount<0||!['full','compact'].includes(presentation))throw new TypeError('invalid region contents');
    for(const folder of folders){if(typeof folder?.id!=='string'||!folder.id.trim()||ids.has(folder.id)||typeof folder.title!=='string'||!folder.title.trim())throw new TypeError('invalid region contents folder');ids.add(folder.id);}
    const caption=folders.length?(labels.folders||(count=>count+' '+(count===1?'folder':'folders')))(folders.length):(labels.documents||(count=>count+' '+(count===1?'document':'documents')))(documentCount),names=folders.map(folder=>folder.title).join(' · ');
    const glyph=folders.length?n('span',{className:'region-contents__stack',content:[S.folderMark({document,count:documentCount}),S.folderMark({document,count:documentCount})]}):S.materialIcon({document,symbol:'description'});
    return n('div',{className:'region-contents region-contents--'+presentation,attributes:{'aria-label':[caption,names].filter(Boolean).join(' · ')},content:[n('div',{className:'region-contents__heading',content:[glyph,n('span',{className:'region-contents__caption',text:caption})]}),...(presentation==='full'&&names?[n('p',{className:'region-contents__names',text:names})]:[])]});
  }

  // REQ-PAP-357 / DET-PAP-350: count geometry is projected; cards are always
  // screen-size content. The component never reads a body or calls a provider.
  function librarySpace(options={}){
    const S=root.PapyrusSignal,document=options.document||root.document,n=(tag,data)=>S.node(tag,{document,...data}),view=document.defaultView||root;
    const fit=options.fit??'standalone',interaction=options.interaction??'region',countPresentation=options.countPresentation??'badge',continuation=options.continuation??'none',labels=options.labels||{},ids=new Set(),objects=new Set(),records=[],byId=new Map(),documents=new Map();
    const states=['current','pending','stale','partial','empty','unavailable','failed','disabled','not_configured','ineligible'];
    if(!['standalone','container'].includes(fit))throw new TypeError('unsupported library space fit');
    if(!['region','heading'].includes(interaction)||!['badge','inspection'].includes(countPresentation))throw new TypeError('unsupported library space interaction/count presentation');
    if(!['none','hint'].includes(continuation))throw new TypeError('unsupported library space continuation');
    if(options.folderActions!=null&&['onAddDocument','onAddFolder','onDelete'].some(key=>typeof options.folderActions[key]!=='function'))throw new TypeError('folder actions require all callbacks');
    function validate(value,parentId=null){
      if(!value||objects.has(value))throw new TypeError('librarySpace requires an acyclic tree');objects.add(value);
      const scope=value.scope,items=value.items??[],children=value.children??[],metadata=value.documents;
      if(typeof scope?.id!=='string'||!scope.id.trim()||typeof scope.title!=='string'||!scope.title.trim()||!Number.isInteger(scope.count)||scope.count<0||!Number.isInteger(scope.directCount)||scope.directCount<0||scope.directCount>scope.count)throw new TypeError('invalid library space counts or scope');
      if(ids.has(scope.id))throw new TypeError('library space IDs must be globally unique');ids.add(scope.id);
      for(const summary of [scope.summary,scope.directSummary])if(summary!=null&&(!states.includes(summary.state)||typeof summary.label!=='string'||(summary.text!=null&&typeof summary.text!=='string')))throw new TypeError('invalid library space summary');
      const policy=scope.actionPolicy;
      if(policy!=null&&(!policy||['addDocument','addFolder','deleteFolder'].some(key=>typeof policy[key]!=='boolean')||Object.keys(policy).some(key=>!['addDocument','addFolder','deleteFolder'].includes(key))))throw new TypeError('invalid library scope action policy');
      if(scope.href!=null)S.navigationHeading({document,title:scope.title,href:scope.href}).controller.destroy();
      if(!Array.isArray(items)||items.length>scope.directCount||items.some(item=>!item?.classList?.contains('rg-node--actionable')||item.parentNode))throw new TypeError('librarySpace requires unowned bounded actionable document previews');
      if(metadata!=null&&(!Array.isArray(metadata)||metadata.length>scope.directCount||items.length||typeof options.createPreview!=='function'))throw new TypeError('librarySpace lazy documents require metadata and a preview factory');
      const record={scope:policy?{...scope,actionPolicy:{...policy}}:scope,parentId,items,entries:[],children:[],direct:false,depth:parentId?byId.get(parentId).depth+1:0};records.push(record);byId.set(scope.id,record);
      function entry(id,item,lazy){if(typeof id!=='string'||!id.trim()||ids.has(id))throw new TypeError('library space document IDs must be unique nonempty text');ids.add(id);const row={id,parentId:scope.id,item,lazy,order:documents.size};documents.set(id,row);record.entries.push(row);}
      for(const item of items)entry(item.querySelector('.rg-node-control')?.dataset.nodeId,item,false);
      for(const value of metadata||[])entry(value?.id,null,true);
      if(!Array.isArray(children))throw new TypeError('librarySpace children must be an array');
      record.children=children.map(child=>validate(child,scope.id));
      if(scope.directCount+record.children.reduce((sum,child)=>sum+child.scope.count,0)!==scope.count)throw new TypeError('library space counts must reconcile');
      return record;
    }
    const tree=validate(options.tree);
    for(const record of [...records])if(record.scope.directCount){
      const id=record.scope.id+'/documents';if(ids.has(id))throw new TypeError('library space direct allocation IDs must be unique');ids.add(id);
      const embedded=record!==tree&&!record.children.some(child=>child.scope.count>0);
      // REQ-PAP-358 / UT-PAP-656: distinct membership owns a distinct gist.
      // Only an embedded leaf shares the identical folder document set.
      const summary=embedded?record.scope.summary:record.scope.directSummary||{state:'unavailable',label:labels.summaryPending||'Summary pending',text:null};
      const direct={scope:{...record.scope,id,title:record===tree?(labels.direct||'Library documents'):embedded?record.scope.title:(labels.documents||'Documents'),count:record.scope.directCount,summary},parentId:record.scope.id,items:record.items,entries:record.entries,children:[],direct:true,embedded,owner:record,depth:embedded?record.depth:record.depth+1};record.allocation=direct;records.push(direct);byId.set(id,direct);
    }
    const initial=options.initial||{};
    if(initial.zoom!=null&&(!Number.isFinite(initial.zoom)||initial.zoom<1)||['panX','panY'].some(key=>initial[key]!=null&&!Number.isFinite(initial[key]))||initial.focusId!=null&&!byId.has(initial.focusId)||initial.revealDocuments!==undefined&&typeof initial.revealDocuments!=='boolean')throw new TypeError('invalid library space camera');
    let destroyed=false,width=0,height=0,zoom=initial.zoom??1,panX=initial.panX??0,panY=initial.panY??0,focusId=initial.focusId??tree.scope.id,revealDocuments=initial.revealDocuments??false,qualifying=false,planning=false,query='',matches=new Set(),regionMatches=new Map(),state=null,gesture=null;
    const listeners=[],headings=[],pointers=new Map(),geometryTargets=new WeakMap(),moving=new Map();let gestureClick=false,pinFrame=null,panFrame=null,pendingPan=false;
    function bind(target,type,callback,settings){target.addEventListener(type,callback,settings);listeners.push([target,type,callback,settings]);}
    function token(name,fallback){
      const value=view.getComputedStyle?.(space).getPropertyValue(name).trim()||'';
      // REQ-PAP-357 / UT-PAP-655: typography roles can be rem-valued;
      // layout budgets and the native heading both consume actual pixels.
      const unit=value.endsWith('rem')?(parseFloat(view.getComputedStyle?.(document.documentElement).fontSize)||16):1;
      return parseFloat(value)*unit||fallback;
    }
    function completeBadgeWidth(badge){
      if(document.createRange){const range=document.createRange();range.selectNodeContents(badge);const text=range.getBoundingClientRect().width,style=view.getComputedStyle(badge);return text+['paddingLeft','paddingRight','borderLeftWidth','borderRightWidth'].reduce((sum,key)=>sum+(parseFloat(style[key])||0),0);}
      return String(badge.textContent).length*6+12;
    }
    function setGeometry(element,key,value){let target=geometryTargets.get(element);if(!target){target={};geometryTargets.set(element,target);}target[key]=value+'px';element.style[key]=target[key];}
    function place(element,box){for(const key of ['x','y','width','height'])setGeometry(element,key==='x'?'left':key==='y'?'top':key,box[key]);}
    function inView(box){return box.x+box.width>0&&box.y+box.height>0&&box.x<width&&box.y<height;}
    // REQ-PAP-357 / DET-PAP-350: actions belong to the visible interior of
    // their exact owner. Clipping never transfers ownership to an ancestor.
    function fitRegionActions(overlay,box,stroke=0){
      const inset=token('--space-library-region-inset',4),left=Math.max(0,box.x+stroke),right=Math.min(width,box.x+box.width-stroke),top=Math.max(0,box.y+stroke),bottom=Math.min(height,box.y+box.height-stroke);
      if(right-left<=2*inset||bottom-top<=2*inset){overlay.hidden=true;overlay.dataset.fits='false';return false;}
      overlay.style.left=(left-box.x-stroke+inset)+'px';overlay.style.top=(top-box.y-stroke)+'px';overlay.style.width=Math.max(0,right-left-2*inset)+'px';
      return overlay.controller.fit({width:Math.max(0,right-left-2*inset),height:Math.max(0,bottom-top-inset)});
    }
    // REQ-PAP-357 / DET-PAP-350: continuation describes actual supplied
    // membership. It is inert paint; the existing folder name owns entry.
    const continuationDescriptions={zoom:'Zoom in to see the remaining documents.',pan:'Pan to see the remaining documents.',unloaded:'Additional documents are not loaded yet.',none:''};
    function paintContinuation(record,body,stroke,ownerBox=record.box){
      const cue=record.continuation;if(!cue)return;cue.hidden=record.continuationState==='none';if(cue.hidden)return;
      const inset=token('--space-library-region-inset',4),left=Math.max(0,body.x),right=Math.min(width,body.x+body.width),top=Math.max(0,body.y);let bottom=Math.min(height,body.y+body.height);
      if(right-left<=2*inset||bottom-top<=2*inset){cue.hidden=true;return;}
      const measure=cue.getBoundingClientRect(),cueWidth=measure.width||cue.textContent.length*6+2*token('--space-related',8),cueHeight=measure.height||token('--type-caption',11)*token('--line-supporting',1.4)+2*inset,viewport=space.getBoundingClientRect();
      const overview=navigator.getBoundingClientRect(),x=left+viewport.left+inset,y=bottom+viewport.top-inset-cueHeight;if(x<overview.right&&x+cueWidth>overview.left&&y<overview.bottom&&y+cueHeight>overview.top)bottom=Math.min(bottom,overview.top-viewport.top-token('--space-related',8));
      cue.hidden=cueWidth>right-left-2*inset||cueHeight>bottom-top-2*inset;if(cue.hidden)return;
      cue.style.left=(left-ownerBox.x-stroke+inset)+'px';cue.style.top=(bottom-ownerBox.y-stroke-inset-cueHeight)+'px';
      const actions=record.actionOverlay||record.owner?.actionOverlay;if(actions&&!actions.hidden){const a=actions.querySelector('.preview-overlay__actions').getBoundingClientRect(),x=left+viewport.left+inset,y=bottom+viewport.top-inset-cueHeight;if(x<a.right&&x+cueWidth>a.left&&y<a.bottom&&y+cueHeight>a.top)cue.hidden=true;}
    }
    function regionActions(record){return interaction==='heading'&&record===tree.allocation?tree.actionOverlay:interaction==='heading'&&record===tree&&tree.allocation?null:record.actionOverlay;}
    function syncRegionActions(record,box,stroke=0){
      const overlay=regionActions(record);if(!overlay)return;
      const entered=revealDocuments&&(focusId===record.scope.id||record.direct&&focusId===record.owner.scope.id||record.allocation?.embedded&&focusId===record.allocation.scope.id);
      overlay.controller.setVisibility(entered?'always':'contextual');return fitRegionActions(overlay,box,stroke);
    }
    // REQ-PAP-357 / UT-PAP-655: only the active projection consumes card slots;
    // unprovided source matches remain truthful without admitting nonmatches.
    function documentContinuation(record,complete){
      return record.displayCount>record.capacity?'zoom':complete<record.displayCount?'pan':(query?matchCount(record):record.scope.count)>record.displayCount?'unloaded':'none';
    }
    function describeRegion(record){
      const continuationState=record.direct?record.continuationState:record.allocation?.embedded?record.allocation.continuationState:'none';
      if(continuation==='hint')record.frame.dataset.documentContinuation=continuationState;
      const description=[record.scope.count+' documents including subfolders',query?matchCount(record)+' source matches':null,record.scope.summary?.label,record.scope.summary?.text,continuation==='hint'?continuationDescriptions[continuationState]:null].filter(Boolean).join(' · ');
      record.heading?.controller.link.setAttribute('aria-description',description);record.hit?.setAttribute('aria-description',description);
    }
    // REQ-PAP-357 / DET-PAP-350: a single loop follows painted camera motion,
    // without creating another camera state or changing owner identity.
    function refreshRegionPins(){
      if(destroyed||interaction!=='heading'||!view.requestAnimationFrame)return;
      const viewport=space.getBoundingClientRect(),relative=e=>{const r=e.getBoundingClientRect();return {x:r.left-viewport.left,y:r.top-viewport.top,width:r.width,height:r.height};};
      for(const record of records)if(regionActions(record))syncRegionActions(record,relative(record.frame),parseFloat(view.getComputedStyle(record.frame).borderLeftWidth)||0);
      if(continuation==='hint')for(const record of records)if(record.continuation)paintContinuation(record,relative(record.body),parseFloat(view.getComputedStyle(record.frame).borderLeftWidth)||0,relative(record.frame));
    }
    function schedulePins(){if(destroyed||interaction!=='heading'||!view.requestAnimationFrame||pinFrame!==null)return;pinFrame=view.requestAnimationFrame(()=>{pinFrame=null;refreshRegionPins();if(moving.size)schedulePins();});}
    function paintDocument(record,row,card){
      if(card.visible&&row.lazy&&!row.item){
        // REQ-PAP-357 / UT-PAP-655: only the final visible slots admit source.
        const item=options.createPreview({id:row.id,parentId:row.parentId});
        if(!item?.classList?.contains('rg-node--actionable')||item.parentNode||item.querySelector('.rg-node-control')?.dataset.nodeId!==row.id)throw new TypeError('preview factory must return an unowned canonical preview with the matching document ID');
        row.item=item;item.classList.add('library-space__document');record.body.append(item);
      }
      const item=row.item;if(!item)return;
      if(!card.visible&&row.lazy){item.controller.destroy();item.remove();row.item=null;return;}
      item.hidden=!card.visible;item.controller.setAvailable(card.visible);item.querySelector('.card').dataset.sourceMatch=String(Boolean(query&&card.match));
      if(card.visible)item.removeAttribute('inert');else item.setAttribute('inert','');item.dataset.searchMatch=String(Boolean(query&&card.match));
      setGeometry(item,'left',card.x-record.box.x-record.bodyBox.x);setGeometry(item,'top',card.y-record.box.y-record.bodyBox.y);
    }
    function planCamera(work){
      if(planning)return work();
      // REQ-PAP-357 / UT-PAP-655: measure without spending motion time or
      // rendering provisional previews, then animate one final target.
      const tracks=[...space.querySelectorAll('.library-space__scope--root,.library-space__allocation,.library-space__body,.library-space__header,.library-space__footer,.library-space__document')].map(element=>{
        const keys=element.classList.contains('library-space__scope--root')||element.classList.contains('library-space__allocation')?['left','top','width','height']:element.classList.contains('library-space__document')?['left','top']:element.classList.contains('library-space__body')?['left','width']:['left'];
        const computed=view.getComputedStyle?.(element),box=element.getBoundingClientRect?.(),parent=element.parentElement?.getBoundingClientRect?.(),parentStyle=element.parentElement&&view.getComputedStyle?.(element.parentElement);
        const painted=box?.width>0&&box?.height>0&&parent?{left:box.left-parent.left-(parseFloat(parentStyle?.borderLeftWidth)||0),top:box.top-parent.top-(parseFloat(parentStyle?.borderTopWidth)||0),width:box.width,height:box.height}:null;
        return {element,keys,before:keys.map(key=>painted&&Number.isFinite(painted[key])?painted[key]+'px':computed?.[key]||element.style[key]||'')};
      });
      planning=true;space.classList.add('library-space--planning');
      try{
        work();
        for(const card of state.documents){const row=documents.get(card.id);paintDocument(byId.get(row.parentId+'/documents'),row,card);}
        // REQ-PAP-357 / UT-PAP-655: CSSOM serializes distant coordinates with
        // fewer digits. Preserve the numeric targets so siblings still tile.
        for(const track of tracks){track.after=track.keys.map(key=>geometryTargets.get(track.element)?.[key]??track.element.style[key]??'');track.keys.forEach((key,index)=>{track.element.style[key]=track.before[index];});}
        tree.frame.getBoundingClientRect?.();
      }finally{planning=false;space.classList.remove('library-space--planning');}
      view.getComputedStyle?.(tree.frame).transitionProperty;tree.frame.getBoundingClientRect?.();
      for(const track of tracks)if(track.after)track.keys.forEach((key,index)=>{track.element.style[key]=track.after[index];});
      refreshRegionPins();schedulePins();
      navigator.controller.configure({world:{width,height},camera:{zoom,panX,panY},bounds:{width,height},regions:overviewRegions()});
    }
    function activate(record,event,fromTitle=false){
      if(destroyed)return;
      // REQ-PAP-357 / UT-PAP-655: only a current title returns one level;
      // an embedded leaf allocation shares its owning folder's visible name.
      const current=focusId===record.scope.id||record.allocation?.embedded&&focusId===record.allocation.scope.id;
      const target=fromTitle&&current?(byId.get(record.parentId)||tree):record;
      focusRegion(target.scope.id,fromTitle&&current?{revealDocuments:false}:{});if(!target.scope.count)target.heading?.controller.link.focus({preventScroll:true});options.onNavigate?.(target.scope,snapshot(),event);
    }
    function inspect(record,event){
      // REQ-PAP-357 / UT-PAP-655: a clamped brief keeps complete inspection;
      // fully readable supporting text needs no duplicate popover.
      const brief=record.brief,complete=!brief.hidden&&(brief.scrollHeight||0)<=(brief.clientHeight||0)&&(brief.scrollWidth||0)<=(brief.clientWidth||0);
      if(destroyed||event.pointerType==='touch')return;
      if(interaction==='heading'){options.onInspect?.({...record.scope,summary:record.scope.summary?{...record.scope.summary}:record.scope.summary,matches:matchCount(record),query},{currentTarget:record.heading.controller.link,anchor:record.heading.controller.link,connectionTarget:record.frame,relatedTarget:event.relatedTarget});return;}
      if(complete||options.folderActions&&record.scope.count===0)return;let anchor=record.actionOverlay&&!record.actionOverlay.hidden?record.frame:null,target=record.heading.controller.link;if(record.header.hidden){target=record.hit;const bounds=space.getBoundingClientRect?.()||{left:0,top:0,right:width,bottom:height},box=target.getBoundingClientRect?.()||bounds,x=Math.max(bounds.left,Math.min(bounds.right,Number.isFinite(event.clientX)?event.clientX:(Math.max(bounds.left,box.left)+Math.min(bounds.right,box.right))/2)),y=Math.max(bounds.top,Math.min(bounds.bottom,Number.isFinite(event.clientY)?event.clientY:(Math.max(bounds.top,box.top)+Math.min(bounds.bottom,box.bottom))/2));anchor={getBoundingClientRect:()=>({left:x,right:x,top:y,bottom:y,width:0,height:0}),contains:value=>target.contains(value)};}options.onInspect?.(record.scope,{currentTarget:target,anchor,relatedTarget:event.relatedTarget});
    }
    function mount(record,isRoot=false){
      const empty=record.scope.count===0,embedded=record.embedded;
      record.frame=n('section',{className:'library-space__scope'+(isRoot?' library-space__scope--root':'')+(embedded?' library-space__scope--direct':'')+(empty?' library-space__scope--empty':''),attributes:{'data-scope-id':record.scope.id,'data-region-depth':record.depth,'aria-label':record.scope.title}});
      record.body=n('div',{className:'library-space__body'});record.brief=n('p',{className:'library-space__brief'});record.brief.hidden=true;
      if(!isRoot&&!embedded){
        record.heading=S.navigationHeading({document,presentation:'region',title:record.scope.title,href:record.scope.href||'#',label:(labels.open||(title=>'Open folder: '+title))(record.scope.title),attributes:{'data-folder-id':record.scope.id},onNavigate:event=>activate(record,event,true)});headings.push(record.heading);
        if(interaction==='heading')record.heading.controller.link.removeAttribute('title');
        let countSlot=null;
        if(countPresentation==='badge'){
        record.badge=S.badge({document,text:(labels.total||String)(record.scope.count),variant:'outline'});
        const maximum=S.badge({document,text:(labels.showing||((x,n)=>`${x} of ${n}`))(record.scope.count,record.scope.count),variant:'outline'});
        const measure=n('span',{className:'library-space__count-measure',attributes:{'aria-hidden':'true'},content:maximum});record.countMeasure=maximum;
        countSlot=record.countSlot=n('span',{className:'library-space__count',content:[record.badge,measure]});}

        const summary=record.scope.summary;record.brief.textContent=summary?.state==='current'?(root.PapyrusMarkdown?.summaryPlainText(document,summary.text||'')??summary.text??''):[summary?.label,summary?.text].filter(Boolean).join(': ');
        record.header=n('div',{className:'library-space__header',content:[S.pageHeader({document,heading:record.heading,extra:countSlot}),record.brief]});
        const link=record.heading.controller.link;let touch=false;
        bind(link,'pointerdown',event=>{touch=event.pointerType==='touch';});bind(link,'keydown',()=>{touch=false;});bind(link,'pointerenter',event=>inspect(record,event));bind(link,'focus',event=>{if(!touch)inspect(record,event);});
        for(const type of ['pointerleave','blur'])bind(link,type,event=>{if(!destroyed)options.onInspectEnd?.(record.scope,event);});
        if(interaction==='region'){record.hit=S.previewSurface({document,label:(labels.zoomRegion||(title=>'Zoom into: '+title))(record.scope.title),onActivate:event=>activate(record,event)});record.hit.classList.add('library-space__hit');if(empty)record.hit.classList.add('library-space__empty-hit');
          bind(record.hit,'pointerenter',event=>inspect(record,event));bind(record.hit,'focus',event=>{if(!touch)inspect(record,event);});bind(record.hit,'pointerdown',event=>{touch=event.pointerType==='touch';});bind(record.hit,'keydown',()=>{touch=false;});
          for(const type of ['pointerleave','blur'])bind(record.hit,type,event=>{if(!destroyed)options.onInspectEnd?.(record.scope,event);});record.frame.append(record.hit);}
        record.frame.append(record.header);
      }
      record.branches=[];
      if(record.direct){for(const item of record.items){item.classList.add('library-space__document');item.hidden=true;item.setAttribute('inert','');record.body.append(item);}}
      else{
        const emptyEntries=record.children.filter(child=>child.scope.count===0).map(child=>mount(child));
        if(emptyEntries.length){const entries=n('div',{className:'library-space__empty-entries',content:emptyEntries});if(empty){if(record.header)record.header.append(entries);else{record.header=n('div',{className:'library-space__header',content:entries});record.frame.append(record.header);}}else{record.footer=n('div',{className:'library-space__footer',content:[n('p',{className:'caption library-space__empty-caption',text:labels.emptyFolders||'Empty folders'}),entries]});record.frame.append(record.footer);}}
        for(const child of [record.allocation,...record.children.filter(child=>child.scope.count>0)].filter(Boolean)){
          const allocation=n('div',{className:'library-space__allocation',attributes:{'data-map-allocation':child.scope.id,'data-parent-id':record.scope.id,'data-count':child.scope.count},content:mount(child)});record.body.append(allocation);record.branches.push({record:child,count:child.scope.count,allocation});
        }
      }
      if(isRoot&&empty)record.body.append(S.listEmpty({document,title:labels.empty||'No saved documents',supporting:labels.emptyDetail||'Empty folders remain available. The library is ready for documents.'}));
      record.frame.append(record.body);
      if(record.direct&&continuation==='hint'){record.continuation=n('p',{className:'caption library-space__continuation',attributes:{'aria-hidden':'true'},text:labels.moreDocuments||'More documents'});record.continuation.hidden=true;record.frame.append(record.continuation);}
      if(options.folderActions&&!record.direct&&(!record.scope.actionPolicy||Object.values(record.scope.actionPolicy).some(Boolean))){
        const emit=(key,event)=>{if(!destroyed)options.folderActions[key]({...record.scope,summary:record.scope.summary?{...record.scope.summary}:record.scope.summary},event);};
        const policy=record.scope.actionPolicy;
        const create=policy&&!policy.addDocument?(policy.addFolder?S.iconButton({document,symbol:'create_new_folder',tooltip:true,label:'New folder in '+record.scope.title,onClick:event=>emit('onAddFolder',event)}):null):S.folderCreate({document,name:record.scope.title,canCreateFolder:policy?policy.addFolder:record.depth<5,unavailable:'omit',tooltips:true,onAddDocument:event=>emit('onAddDocument',event),onAddFolder:event=>emit('onAddFolder',event)});
        const remove=(policy?policy.deleteFolder:!isRoot&&record.scope.count===0&&!record.children.length)?S.iconButton({document,symbol:'delete',tooltip:true,label:labels.deleteFolder?.(record.scope.title)||'Delete folder: '+record.scope.title,onClick:event=>emit('onDelete',event)}):null;
        // REQ-PAP-357 / DET-PAP-350: direct documents share the Library owner;
        // the visible action host is their region, never the outer canvas.
        const owner=isRoot&&interaction==='heading'&&record.allocation?record.allocation.frame:record.frame;
        record.actionOverlay=previewOverlay({document,owner,inset:interaction==='heading'?'region':'none',visibility:isRoot&&interaction==='region'?'always':'contextual',actions:S.actionGroup({document,layout:'context',actions:[create,remove].filter(Boolean)})});record.actionOverlay.dataset.actionFolderId=record.scope.id;owner.append(record.actionOverlay);
      }
      // REQ-PAP-357 / DET-PAP-350: a framed Documents allocation offers
      // creation in its real parent, never independent folder operations.
      if(options.folderActions&&interaction==='heading'&&record.direct&&!record.embedded&&record.owner!==tree&&(!record.owner.scope.actionPolicy||record.owner.scope.actionPolicy.addDocument)){
        const scope=record.owner.scope,create=S.folderCreate({document,name:scope.title,canCreateFolder:false,unavailable:'omit',tooltips:true,onAddDocument:event=>{if(!destroyed)options.folderActions.onAddDocument({...scope,summary:scope.summary?{...scope.summary}:scope.summary},event);}});
        record.actionOverlay=previewOverlay({document,owner:record.frame,inset:'region',actions:S.actionGroup({document,layout:'context',actions:[create]})});record.actionOverlay.dataset.actionFolderId=record.scope.id;record.frame.append(record.actionOverlay);
      }
      return record.frame;
    }
    const space=n('section',{className:'library-space library-space--'+fit,attributes:{tabindex:'0','aria-label':labels.region||'Library. Zoom into an area to reveal documents.'},content:mount(tree,true)});
    if(tree.actionOverlay&&interaction==='region')space.append(tree.actionOverlay);
    const out=S.iconButton({document,symbol:'remove',tooltip:true,label:labels.zoomOut||'Zoom out',onClick:()=>{if(!destroyed)setZoom(Math.max(1,zoom/1.4));}});
    const into=S.iconButton({document,symbol:'add',tooltip:true,label:labels.zoomIn||'Zoom in',onClick:()=>{if(!destroyed)setZoom(zoom*1.4);}});
    const fitButton=S.iconButton({document,symbol:'center_focus_strong',tooltip:true,label:labels.fit||'View entire library',onClick:()=>{if(!destroyed)fitLibrary();}});
    const navigator=S.overviewNavigator({document,actions:S.actionGroup({document,layout:'toolbar',actions:[out,into,fitButton]}),onNavigate:overviewIntent});space.append(navigator);
    function overviewIntent(value,event){
      if(destroyed)return;if(value.mode==='fit'){fitLibrary();return;}
      if(value.mode==='focus'&&byId.has(value.regionId)){activate(byId.get(value.regionId),event);return;}
      if(zoom<=1.00001)return;if(value.regionId)focusId=value.regionId;panViewport(width/2-value.x*zoom,height/2-value.y*zoom);
    }
    // REQ-PAP-357 / UT-PAP-655: direct manipulation and viewport membership
    // share one painted frame. Zoom/navigation retain their animated targets.
    function flushPan(){
      if(destroyed||!pendingPan)return;
      if(panFrame!==null)view.cancelAnimationFrame?.(panFrame);panFrame=null;pendingPan=false;
      space.classList.add('library-space--panning');
      try{paintPan();tree.frame.getBoundingClientRect?.();navigator.getBoundingClientRect?.();}
      finally{space.classList.remove('library-space--panning');}
    }
    // REQ-PAP-357 / UT-PAP-655: pan reuses the calculated geometry. Only
    // camera translation, visible previews and viewport-owned pins change.
    function paintPan(){
      if(!state){layout({width,height});return;}
      const dx=panX-state.panX,dy=panY-state.panY;
      for(const record of records)if(record.box){record.box.x+=dx;record.box.y+=dy;}
      for(const record of records)if(record.direct){
        let shown=0,complete=0;
        record.entries.forEach(row=>{
          const card=row.card;card.x+=dx;card.y+=dy;card.visible=row.admitted&&inView(card);paintDocument(record,row,card);
          if(card.visible)shown++;
          if(row.admitted&&card.x>=-.01&&card.y>=-.01&&card.x+card.width<=width+.01&&card.y+card.height<=height+.01)complete++;
        });
        record.shown=shown;record.continuationState=documentContinuation(record,complete);
      }
      function aggregate(record){return record.shown=record.direct?record.shown:(record.allocation?aggregate(record.allocation):0)+record.children.reduce((sum,child)=>sum+aggregate(child),0);}
      aggregate(tree);
      for(const scope of state.scopes){const record=byId.get(scope.id);scope.x+=dx;scope.y+=dy;scope.shown=record.shown||0;scope.detail=scope.shown?'previews':record.labelDetail||'label';record.frame.dataset.detail=scope.detail;describeRegion(record);}
      state.panX=panX;state.panY=panY;state.focusId=focusId;
      setGeometry(tree.frame,'left',panX);setGeometry(tree.frame,'top',panY);refreshRegionPins();
      navigator.controller.configure({world:{width,height},camera:{zoom,panX,panY},bounds:{width,height},regions:overviewRegions()});options.onChange?.(snapshot());
    }
    function panViewport(x,y){
      if(destroyed)return;panX=x;panY=y;pendingPan=true;
      if(!view.requestAnimationFrame){flushPan();return;}
      if(panFrame===null)panFrame=view.requestAnimationFrame(()=>{panFrame=null;flushPan();});
    }
    // REQ-PAP-357 / DET-PAP-350: the overview uses these same scene rectangles,
    // inverse-projected after semantic header/footer reservations are measured.
    function overviewRegions(){return state.scopes.map(scope=>({id:scope.id,parentId:scope.parentId,title:byId.get(scope.id).scope.title,count:scope.count,x:(scope.x-panX)/zoom,y:(scope.y-panY)/zoom,width:scope.width/zoom,height:scope.height/zoom,match:Boolean(query&&scope.matches)}));}
    // REQ-PAP-357 / DET-PAP-350: Bruls/Huizing/van Wijk squarification,
    // applied identically to the complete reserved content rectangle at every depth.
    function partition(branches,box){
      const ordered=branches.map((branch,order)=>({branch,order})).sort((a,b)=>b.branch.count-a.branch.count||a.order-b.order).map(row=>row.branch);
      if(!ordered.length)return [];
      const total=ordered.reduce((sum,branch)=>sum+branch.count,0),result=[];
      if(!box.width||!box.height){
        let offset=0;ordered.forEach((branch,index)=>{const length=box.width||box.height,extent=index===ordered.length-1?length-offset:length*branch.count/total;
          result.push({branch,box:box.width?{x:box.x+offset,y:box.y,width:extent,height:0}:{x:box.x,y:box.y+offset,width:0,height:extent}});offset+=extent;});return result;
      }
      const unit=box.width*box.height/total;let remaining={...box},remainingCount=total,index=0;
      function worst(row,side){const areas=row.map(branch=>branch.count*unit),sum=areas.reduce((a,b)=>a+b,0),squared=sum*sum,sideSquared=side*side;return Math.max(sideSquared*Math.max(...areas)/squared,squared/(sideSquared*Math.min(...areas)));}
      while(index<ordered.length){
        const side=Math.min(remaining.width,remaining.height),row=[];let quality=Infinity;
        while(index<ordered.length){const next=worst([...row,ordered[index]],side);if(row.length&&next>quality)break;row.push(ordered[index++]);quality=next;}
        const rowCount=row.reduce((sum,branch)=>sum+branch.count,0),vertical=remaining.width>=remaining.height,extent=vertical?remaining.width:remaining.height,strip=rowCount===remainingCount?extent:extent*rowCount/remainingCount,length=vertical?remaining.height:remaining.width;let offset=0;
        row.forEach((branch,itemIndex)=>{const itemExtent=itemIndex===row.length-1?length-offset:length*branch.count/rowCount;
          result.push({branch,box:vertical?{x:remaining.x,y:remaining.y+offset,width:strip,height:itemExtent}:{x:remaining.x+offset,y:remaining.y,width:itemExtent,height:strip}});offset+=itemExtent;
        });
        if(vertical){remaining.x+=strip;remaining.width=Math.max(0,remaining.width-strip);}else{remaining.y+=strip;remaining.height=Math.max(0,remaining.height-strip);}remainingCount-=rowCount;
      }
      return result;
    }
    function layout(size,notify=true){
      if(!size||!Number.isFinite(size.width)||!Number.isFinite(size.height)||size.width<=0||size.height<=0)throw new TypeError('library space dimensions must be positive and finite');if(destroyed)return;
      if(panFrame!==null)view.cancelAnimationFrame?.(panFrame);panFrame=null;pendingPan=false;
      const previousWidth=width,previousHeight=height;width=size.width;height=size.height;
      if(previousWidth&&previousWidth!==width)panX=width*(panX/previousWidth);if(previousHeight&&previousHeight!==height)panY=height*(panY/previousHeight);
      const inset=token('--space-content',16),regionInset=token('--space-library-region-inset',4),gutter=token('--space-related',8),edge=token('--stroke-structural',1),cardWidth=180;
      const nextDocuments=[],nextScopes=[];
      function visit(record,box,origin,isRoot=false){
        // REQ-PAP-357 / UT-PAP-655: large and small frames share one inset;
        // only an insufficient rectangle clamps it, never zoom or a breakpoint.
        const absolute={x:origin.x+box.x,y:origin.y+box.y,width:box.width,height:box.height},framed=!isRoot&&!record.embedded,stroke=framed&&box.width>=2*edge&&box.height>=2*edge?edge:0,padding=framed?Math.min(regionInset+stroke,box.width/2,box.height/2):0;
        record.box=absolute;record.frame.dataset.collapsed=String(framed&&stroke===0);record.frame.dataset.match=String(query.length>0&&matchCount(record)>0);
        // REQ-PAP-357 / UT-PAP-655: text belongs to its allocation, not a viewport sliver.
        const headerWidth=Math.max(0,box.width-2*padding);
        const actionOverlay=regionActions(record);
        if(actionOverlay){
          if(interaction==='heading'){
            syncRegionActions(record,absolute,stroke);
          }else{
            const rootHost=record===tree,actionWidth=rootHost?width:headerWidth;actionOverlay.style.width=actionWidth+'px';actionOverlay.style.left=(rootHost?0:padding-stroke)+'px';
            actionOverlay.controller.fit({width:actionWidth,height:Math.max(0,rootHost?height:box.height-2*padding)});
          }
        }
        const count=matchCount(record);if(record.badge){record.badge.hidden=false;record.badge.textContent=query?(labels.showing||((x,n)=>`${x} of ${n}`))(count,record.scope.count):(labels.total||String)(record.scope.count);}
        let footerHeight=0;if(record.footer){
          record.footer.hidden=false;record.footer.style.width=headerWidth+'px';record.footer.style.left=(padding-stroke)+'px';
          function fitEmpty(child,available){const targetWidth=Math.max(0,Math.min(available,token('--measure-library-empty-inline',160))-2*regionInset-2*edge);if(!child.countSlot){child.heading.controller.layout({width:targetWidth,height:2*token('--type-region-name-min',10)*1.12});for(const nested of child.children)fitEmpty(nested,targetWidth);return;}child.countSlot.hidden=false;child.badge.hidden=false;child.badge.textContent=query?(labels.showing||((x,n)=>`${x} of ${n}`))(0,0):(labels.total||String)(0);const maximum=child.countMeasure.getBoundingClientRect?.(),countWidth=Math.min(targetWidth,maximum?.width||58);child.countSlot.style.width=countWidth+'px';child.countSlot.style.height=(maximum?.height||20)+'px';child.badge.hidden=completeBadgeWidth(child.badge)>countWidth+.01;const beside=child.heading.controller.layout({width:Math.max(0,targetWidth-countWidth-inset),height:2*token('--type-region-name-min',10)*1.12});if(beside.orientation==='hidden')child.heading.controller.layout({width:targetWidth,height:2*token('--type-region-name-min',10)*1.12});for(const nested of child.children)fitEmpty(nested,targetWidth);}
          for(const child of record.children.filter(child=>!child.scope.count))fitEmpty(child,headerWidth);
          const measured=(record.footer.getBoundingClientRect?.().height||record.footer.offsetHeight||record.children.filter(child=>!child.scope.count).length*44)+gutter;
          const name=record.heading?.controller.layout({width:headerWidth,height:Math.max(0,box.height-2*padding)}),parentMinimum=name?(name.height+token('--control-badge-block-size',20)+inset+gutter):0;
          record.footer.hidden=headerWidth<=0||measured+parentMinimum>Math.max(0,box.height-2*padding);if(!record.footer.hidden)footerHeight=measured;record.footer.style.bottom=(padding-stroke)+'px';
        }
        // REQ-PAP-357 / UT-PAP-655: zero-weight navigation cannot take the
        // last readable title line from the count-weighted child structure.
        function childNamesFit(bodyHeight){
          const minimum=token('--type-region-name-min',10),childPadding=2*(regionInset+edge);
          return partition(record.branches,{x:0,y:0,width:Math.max(0,box.width-2*padding),height:Math.max(0,bodyHeight)}).every(({branch,box:child})=>branch.record.embedded||child.width>=childPadding+2*minimum&&child.height>=childPadding+minimum*1.12);
        }
        let headerHeight=0,detail='hidden';
        for(let attempt=0;attempt<2;attempt++){
        headerHeight=0;detail='hidden';
        if(record.header){
          record.header.hidden=false;record.brief.hidden=true;
          record.header.style.width=headerWidth+'px';record.header.style.left=(padding-stroke)+'px';record.header.style.top=(padding-stroke)+'px';
          const availableHeight=Math.max(0,box.height-2*padding-footerHeight),heading=record.heading?.controller;
          let fitted=null;
          if(heading?.layout){
            if(!record.countSlot)fitted=heading.layout({width:headerWidth,height:availableHeight});else{
            record.countSlot.hidden=false;
            const maximum=record.countMeasure.getBoundingClientRect?.(),badgeWidth=Math.min(headerWidth,maximum?.width||String(record.scope.count).length*6+40),badgeHeight=maximum?.height||20;
            record.countSlot.style.width=badgeWidth+'px';record.countSlot.style.height=badgeHeight+'px';
            // REQ-PAP-357 / UT-PAP-655: reserve stable filtered geometry,
            // but admit a browse total by its own actual rendered width.
            record.badge.hidden=completeBadgeWidth(record.badge)>badgeWidth+.01;
            fitted=heading.layout({width:headerWidth,height:availableHeight});
            const full=fitted,fullTruncated=record.heading.dataset.truncated==='true';
            const alongside=heading.layout({width:Math.max(0,headerWidth-badgeWidth-inset),height:availableHeight});
            // The title owns readable space before the total pill. Counts can
            // wrap below it, but cannot turn a complete name into an ellipsis.
            if(alongside.orientation==='horizontal'&&record.heading.dataset.truncated==='false'&&(fullTruncated||alongside.fontSize>=full.fontSize))fitted=alongside;
            else fitted=heading.layout({width:headerWidth,height:availableHeight});
            const sameRow=fitted.orientation==='horizontal'&&fitted.width+inset+badgeWidth<=headerWidth+.01;
            record.countSlot.hidden=fitted.orientation==='hidden'||(!sameRow&&fitted.height+inset+badgeHeight>availableHeight);}
          }
          const labelled=fitted?fitted.orientation!=='hidden':headerWidth>=token('--measure-library-label-inline',88)&&box.height>=token('--measure-library-label-block',42);
          record.header.hidden=!labelled;
          let summary=false;
          const briefStyle=view.getComputedStyle?.(record.brief),briefFont=parseFloat(briefStyle?.fontSize)||token('--type-control',14),briefLine=parseFloat(briefStyle?.lineHeight)||briefFont*token('--line-supporting',1.4);
          function measureHeader(lines=0){return (record.header.getBoundingClientRect?.().height||record.header.offsetHeight||(fitted?.height||28)+(!record.countSlot||record.countSlot.hidden?0:20)+(lines?gutter+lines*briefLine:0))+gutter;}
          headerHeight=labelled?measureHeader():0;
          // REQ-PAP-357 / UT-PAP-655: text uses actual native space.
          // Preserve the last full-size preview.
          const entries=record.direct?record.entries:record.allocation?.embedded?record.allocation.entries:[],cardHeight=record.items[0]?.getBoundingClientRect?.().height||token('--reference-actionable-block',273.25);
          const previewFits=entries.length>0&&box.width-2*padding>=cardWidth&&availableHeight-headerHeight>=cardHeight;
          if(labelled&&record.brief.textContent&&headerWidth>=2*briefFont){
            for(const lines of [2,1]){
              record.brief.style.webkitLineClamp=String(lines);record.brief.hidden=false;
              const candidate=measureHeader(lines);
              if(candidate<=availableHeight&&childNamesFit(availableHeight-candidate)&&(!previewFits||availableHeight-candidate>=cardHeight)){summary=true;headerHeight=candidate;break;}
            }
            if(!summary)record.brief.hidden=true;
          }
          detail=labelled?(summary?'summary':'label'):'hidden';

        }
        if(footerHeight&&!childNamesFit(box.height-2*padding-headerHeight-footerHeight)){record.footer.hidden=true;footerHeight=0;continue;}
        break;
        }
        const body={x:padding,y:Math.min(box.height-padding,padding+headerHeight),width:Math.max(0,box.width-2*padding),height:Math.max(0,box.height-2*padding-headerHeight-footerHeight)};place(record.body,{...body,x:body.x-stroke,y:body.y-stroke});
        // Vertical reservations are atomic; cap the clipped body against the
        // currently animated parent height, not only its settled target.
        record.body.style.maxHeight='max(0px, calc(100% - '+(body.y-stroke)+'px - '+(padding+footerHeight-stroke)+'px))';
        record.bodyBox={...body};record.labelDetail=detail;let shown=0;
        if(record.direct){
          const cardHeight=record.items[0]?.getBoundingClientRect?.().height||token('--reference-actionable-block',273.25),lineCount=Math.floor((body.height+gutter)/(cardHeight+gutter));let columns=Math.floor((body.width+gutter)/(cardWidth+gutter));
          // REQ-PAP-357 / UT-PAP-655: prefer a complete on-screen grid when
          // it fits; a larger collection retains its full region and panning.
          record.displayCount=record.entries.reduce((count,row)=>count+Number(!query||matches.has(row.id)),0);
          if(revealDocuments&&record.displayCount){const visibleWidth=Math.max(0,Math.min(absolute.x+body.x+body.width,width)-Math.max(0,absolute.x+body.x)),visibleHeight=Math.max(0,Math.min(absolute.y+body.y+body.height,height)-Math.max(0,absolute.y+body.y)),visibleColumns=Math.floor((visibleWidth+gutter)/(cardWidth+gutter)),visibleRows=Math.floor((visibleHeight+gutter)/(cardHeight+gutter));if(absolute.x+body.x>=0&&absolute.y+body.y>=0&&visibleColumns*visibleRows>=record.displayCount)columns=Math.min(columns,visibleColumns);}
          const capacity=Math.max(0,columns*lineCount);record.capacity=capacity;let complete=0,slot=0;
          record.entries.forEach(row=>{
            // REQ-PAP-357 / UT-PAP-655: compact matching cards in source order,
            // preserving every metadata row and never spending an unrelated slot.
            const id=row.id,index=!query||matches.has(id)?slot++:-1,x=index>=0&&columns?index%columns*(cardWidth+gutter):0,y=index>=0&&columns?Math.floor(index/columns)*(cardHeight+gutter):0;
            const card={id,parentId:record.parentId,x:absolute.x+body.x+x,y:absolute.y+body.y+y,width:cardWidth,height:cardHeight,visible:false,match:matches.has(id)};
            row.card=card;row.admitted=index>=0&&index<capacity;card.visible=row.admitted&&inView(card);
            if(!planning)paintDocument(record,row,card);
            if(row.admitted&&card.x>=-.01&&card.y>=-.01&&card.x+card.width<=width+.01&&card.y+card.height<=height+.01)complete++;
            if(card.visible)shown++;nextDocuments.push(card);
          });if(shown)detail='previews';
          record.continuationState=documentContinuation(record,complete);
          if(continuation==='hint')paintContinuation(record,{x:absolute.x+body.x,y:absolute.y+body.y,width:body.width,height:body.height},stroke);
        }else{
          function emptyScope(child,x,y){if(child.actionOverlay){const target=child.frame.getBoundingClientRect();if(interaction==='heading'){const viewport=space.getBoundingClientRect();syncRegionActions(child,{x:target.left-viewport.left,y:target.top-viewport.top,width:target.width,height:target.height},parseFloat(view.getComputedStyle?.(child.frame).borderLeftWidth)||0);}else child.actionOverlay.controller.fit({width:target.width,height:target.height});}child.box={x:Math.max(panX,Math.min(panX+width*zoom,x)),y:Math.max(panY,Math.min(panY+height*zoom,y)),width:0,height:0};if(child.badge)child.badge.textContent=query?(labels.showing||((x,n)=>`${x} of ${n}`))(0,0):(labels.total||String)(0);child.frame.dataset.match='false';nextScopes.push({id:child.scope.id,parentId:child.parentId,count:0,directCount:0,shown:0,matches:0,...child.box,empty:true,detail:'label'});let childY=y+(child.header?.children[0]?.getBoundingClientRect?.().height||28)+gutter;for(const nested of child.children){emptyScope(nested,x+inset,childY);childY+=(nested.frame.getBoundingClientRect?.().height||28)+gutter;}}
          let emptyY=record.footer?absolute.y+box.height-padding-footerHeight+gutter:absolute.y+padding;for(const child of record.children.filter(child=>!child.scope.count)){emptyScope(child,absolute.x+padding,emptyY);emptyY+=(child.frame.getBoundingClientRect?.().height||28)+gutter;}
          for(const {branch,box:allocation}of partition(record.branches,{x:0,y:0,width:body.width,height:body.height})){
            // REQ-PAP-357 / DET-PAP-350: recurse over the whole content plane;
            // no per-child gutter may change its count-proportional outer area.
            place(branch.allocation,allocation);
            shown+=visit(branch.record,allocation,{x:absolute.x+body.x,y:absolute.y+body.y});
          }
          if(shown)detail='previews';
        }
        record.shown=shown;describeRegion(record);
        record.frame.dataset.detail=detail;record.frame.dataset.matchCount=String(count);
        nextScopes.push({id:record.scope.id,parentId:record.parentId,count:record.scope.count,directCount:record.scope.directCount,shown,matches:count,...absolute,...(record.scope.count===0?{width:0,height:0}:{}),empty:record.scope.count===0,detail});return shown;
      }
      place(tree.frame,{x:panX,y:panY,width:width*zoom,height:height*zoom});visit(tree,{x:panX,y:panY,width:width*zoom,height:height*zoom},{x:0,y:0},true);
      const order=new Map(records.map((record,index)=>[record.scope.id,index]));nextScopes.sort((a,b)=>order.get(a.id)-order.get(b.id));nextDocuments.sort((a,b)=>documents.get(a.id).order-documents.get(b.id).order);
      state={width,height,zoom,focusId,panX,panY,query,revealDocuments,scopes:nextScopes,documents:nextDocuments};space.dataset.zoom=String(zoom);space.dataset.search=String(Boolean(query));out.disabled=zoom<=1.00001;
      if(!planning){refreshRegionPins();schedulePins();}
      if(!planning)navigator.controller.configure({world:{width,height},camera:{zoom,panX,panY},bounds:{width,height},regions:overviewRegions()});
      if(revealDocuments&&!qualifying&&(previousWidth!==width||previousHeight!==height))expandDocuments(byId.get(focusId));
      if(notify)options.onChange?.(snapshot());
    }
    function matchCount(record){if(record.direct)return regionMatches.get(record.parentId)??record.entries.reduce((total,row)=>total+Number(matches.has(row.id)),0);return (record.allocation?matchCount(record.allocation):0)+record.children.reduce((sum,child)=>sum+matchCount(child),0);}
    function snapshot(){return state?{...state,scopes:state.scopes.map(scope=>({...scope})),documents:state.documents.map(item=>({...item}))}:{width,height,zoom,focusId,panX,panY,query,revealDocuments,scopes:[],documents:[]};}
    function setZoom(value,point={}){
      if(!Number.isFinite(value)||value<1||point.x!=null&&!Number.isFinite(point.x)||point.y!=null&&!Number.isFinite(point.y))throw new TypeError('library space zoom must be finite and >=1');if(destroyed)return;
      revealDocuments=false;if(value===1){fitLibrary();return;}const factor=value/zoom,x=point.x??width/2,y=point.y??height/2;
      panX=x-(x-panX)*factor;panY=y-(y-panY)*factor;zoom=value;if(width&&height)layout({width,height});
    }
    function fitLibrary(){if(destroyed)return;revealDocuments=false;zoom=1;panX=0;panY=0;focusId=tree.scope.id;if(width&&height)layout({width,height});}
    function expandDocuments(record,align=false){
      if(!record||!width||!height)return;if(!planning)return planCamera(()=>expandDocuments(record,align));qualifying=true;
      // REQ-PAP-357 / UT-PAP-655: entry allocates the complete supplied grid,
      // while viewport virtualization continues to mount only visible cards.
      const allocations=[];function collect(node){if(node.direct){if(node.displayCount)allocations.push(node);}else{if(node.allocation)collect(node.allocation);node.children.forEach(collect);}}collect(record);
      try{while(allocations.some(node=>node.capacity<node.displayCount)){
        const gutter=token('--space-related',8),cardHeight=token('--reference-actionable-block',273.25);
        // REQ-PAP-357 / UT-PAP-655: use complete integer card grids, not area
        // alone. Native header/footer reservations are additional to the grid.
        const factor=Math.max(1.005,...allocations.filter(node=>node.capacity<node.displayCount).map(node=>{
          const body=node.bodyBox,box=node.box,extraWidth=box.width-body.width,extraHeight=box.height-body.height;let best=Infinity;
          for(let columns=1;columns<=node.displayCount;columns++){
            const rows=Math.ceil(node.displayCount/columns),neededWidth=columns*(180+gutter)-gutter+extraWidth,neededHeight=rows*(cardHeight+gutter)-gutter+extraHeight;
            best=Math.min(best,Math.max(neededWidth/Math.max(1,box.width),neededHeight/Math.max(1,box.height)));
          }
          return best*1.005;
        }));
        const anchor=record.box;panX=anchor.x-(anchor.x-panX)*factor;panY=anchor.y-(anchor.y-panY)*factor;zoom*=factor;layout({width,height},false);if(align){const margin=token('--space-related',8);panX+=margin-record.box.x;panY+=margin-record.box.y;layout({width,height},false);}
      }}finally{qualifying=false;}
    }
    // REQ-PAP-359 / ST-PAP-303: zero-weight footer targets keep their
    // exact owner and become fully reachable without inventing document area.
    function revealEmptyTarget(record){
      if(record===tree||record.scope.count||!options.folderActions||!record.frame||!width||!height)return;
      const viewport=space.getBoundingClientRect(),target=record.frame.getBoundingClientRect(),margin=token('--space-related',8);
      const delta=(start,end,min,max)=>start<min?min-start:end>max?max-end:0;
      const dx=delta(target.left,target.right,viewport.left+margin,viewport.right-margin),dy=delta(target.top,target.bottom,viewport.top+margin,viewport.bottom-margin);
      if(dx||dy){panX+=dx;panY+=dy;layout({width,height},false);}
    }
    function focusRegion(id,settings={}){
      if(!settings||settings.revealDocuments!==undefined&&typeof settings.revealDocuments!=='boolean')throw new TypeError('invalid full-document entry intent');
      // REQ-PAP-357 / UT-PAP-655: ordinary parent entry reveals the next
      // folder level; only a leaf/direct target requests its complete grid.
      if(destroyed||!byId.has(id))return false;flushPan();const requested=byId.get(id),structure=requested.children.some(child=>child.scope.count>0),full=requested.scope.count>0&&requested!==tree&&(settings.revealDocuments??!structure);
      if(focusId===id&&revealDocuments&&full){expandDocuments(requested);options.onChange?.(snapshot());return true;}
      if(focusId===id&&requested!==tree&&requested.scope.count>0&&zoom>1&&!revealDocuments&&!full&&settings.revealDocuments===undefined){options.onChange?.(snapshot());return true;}
      let ancestor=requested.parentId,descending=false;while(ancestor){if(ancestor===focusId&&focusId!==tree.scope.id){descending=true;break;}ancestor=byId.get(ancestor).parentId;}
      const minimumZoom=descending&&requested.scope.count>0?zoom*1.12:1.12;let record=requested;while(!record.scope.count&&record.parentId)record=byId.get(record.parentId);focusId=id;revealDocuments=full;
      // REQ-PAP-357 / UT-PAP-655: fitting the root must also keep an
      // empty target in its footer reachable for the next title activation.
      if(record===tree){zoom=1;panX=0;panY=0;if(width&&height)planCamera(()=>{layout({width,height},false);revealEmptyTarget(requested);});options.onChange?.(snapshot());return true;}
      if(!width||!height){return true;}
      planCamera(()=>{
        // Fit native header/body reservations; descendant entry never retreats.
        for(let i=0;i<4;i++){
          const box=record.box;if(!box?.width||!box?.height)break;const margin=token('--space-related',8),factor=Math.max(minimumZoom/zoom,Math.min((width-2*margin)/box.width,(height-2*margin)/box.height));
          panX=width/2-(box.x+box.width/2-panX)*factor;panY=height/2-(box.y+box.height/2-panY)*factor;zoom*=factor;layout({width,height},false);
        }
        const fitted=record.box,margin=token('--space-related',8);panX+=margin-fitted.x;panY+=margin-fitted.y;layout({width,height},false);
        if(revealDocuments)expandDocuments(record,true);
        revealEmptyTarget(requested);
      });
      options.onChange?.(snapshot());return true;
    }
    function setMatches(values,settings={}){
      if(!Array.isArray(values)||new Set(values).size!==values.length||values.some(id=>!documents.has(id))||settings.query!=null&&typeof settings.query!=='string')throw new TypeError('library space matches must be unique known document IDs');if(destroyed)return;
      const counts=new Map();if(settings.regions!=null){if(!Array.isArray(settings.regions))throw new TypeError('library space region matches must be an array');for(const value of settings.regions){const record=byId.get(value?.id),loaded=values.filter(id=>documents.get(id).parentId===value?.id).length;if(!record||record.direct||counts.has(value.id)||!Number.isInteger(value.count)||value.count<loaded||value.count>record.scope.directCount)throw new TypeError('invalid library space region match counts');counts.set(value.id,value.count);}}
      query=(settings.query||'').trim();matches=query?new Set(values):new Set();regionMatches=query?counts:new Map();if(width&&height)layout({width,height});
    }
    function focusItem(id){
      if(destroyed)return false;flushPan();const row=documents.get(id);if(row&&query&&!matches.has(id))return false;if(row){const present=state?.documents.find(item=>item.id===id);if(!present?.visible||present.x<0||present.y<0||present.x+present.width>width||present.y+present.height>height){focusRegion(row.parentId+'/documents');const box=state?.documents.find(item=>item.id===id);if(box){panX+=(width-box.width)/2-box.x;panY+=(height-box.height)/2-box.y;layout({width,height});}}const control=row.item?.querySelector('.rg-node-control');if(control&&!row.item.hidden){control.focus({preventScroll:true});return true;}return false;}
      const record=byId.get(id);if(!record)return false;if(!inView(record.box||{x:0,y:0,width:0,height:0}))focusRegion(id);(record.heading?.controller.link||space).focus({preventScroll:true});return true;
    }
    function excluded(event){return event.target.closest?.('input,textarea,select,[contenteditable]');}
    bind(space,'keydown',event=>{gestureClick=false;if(destroyed||excluded(event))return;if(['+','='].includes(event.key)){event.preventDefault();setZoom(zoom*1.4);}else if(['-','_'].includes(event.key)){event.preventDefault();setZoom(Math.max(1,zoom/1.4));}else if(event.key==='Home'){event.preventDefault();fitLibrary();}});
    bind(space,'wheel',event=>{if(destroyed||excluded(event))return;if(event.ctrlKey||event.metaKey){event.preventDefault();const bounds=space.getBoundingClientRect?.()||{left:0,top:0};setZoom(Math.max(1,zoom*Math.exp(-event.deltaY*.003)),{x:event.clientX-bounds.left,y:event.clientY-bounds.top});}else if(zoom>1){event.preventDefault();panViewport(panX-event.deltaX,panY-event.deltaY);}},{passive:false});
    function pointerMove(event){
      if(destroyed||!pointers.has(event.pointerId))return;pointers.set(event.pointerId,{x:event.clientX,y:event.clientY});if(pointers.size!==2)return;
      const [a,b]=[...pointers.values()],distance=Math.hypot(a.x-b.x,a.y-b.y),bounds=space.getBoundingClientRect?.()||{left:0,top:0},point={x:(a.x+b.x)/2-bounds.left,y:(a.y+b.y)/2-bounds.top};
      if(gesture?.distance>0&&distance>0){event.preventDefault();setZoom(Math.max(1,zoom*distance/gesture.distance),point);}gesture={distance};
    }
    bind(space,'pointerdown',event=>{if(destroyed||excluded(event))return;if(!pointers.size)gestureClick=false;if(event.pointerType!=='touch')return;pointers.set(event.pointerId,{x:event.clientX,y:event.clientY});if(pointers.size===2){const [a,b]=[...pointers.values()];gestureClick=true;gesture={distance:Math.hypot(a.x-b.x,a.y-b.y)};for(const [id]of pointers){try{space.setPointerCapture?.(id);}catch{/* Capture can be refused by the host; in-viewport input remains usable. */}}event.preventDefault();}});
    bind(space,'click',event=>{if(gestureClick){gestureClick=false;event.preventDefault();event.stopPropagation();}},{capture:true});
    bind(space,'pointermove',pointerMove,{passive:false});for(const type of ['pointerup','pointercancel'])bind(space,type,event=>{pointers.delete(event.pointerId);gesture=null;});
    for(const type of ['transitionrun','transitionend','transitioncancel'])bind(space,type,event=>{
      if(interaction!=='heading'||!event.target.matches?.('.library-space__scope--root,.library-space__allocation,.library-space__body,.library-space__header,.library-space__footer'))return;
      if(type==='transitionrun'){if(!moving.has(event.target))moving.set(event.target,new Set());moving.get(event.target).add(event.propertyName);}else{moving.get(event.target)?.delete(event.propertyName);if(!moving.get(event.target)?.size)moving.delete(event.target);}schedulePins();
    });
    function resize(){if(destroyed)return;const box=space.getBoundingClientRect?.();if(box?.width>0&&box?.height>0)layout({width:box.width,height:box.height});}
    document.fonts?.ready.then(()=>{if(!destroyed&&width&&height)layout({width,height});});
    const observer=root.ResizeObserver?new root.ResizeObserver(resize):null;observer?.observe(space);view.addEventListener?.('resize',resize);root.requestAnimationFrame?.(resize);
    // REQ-PAP-358 / DET-PAP-351: cached descriptions update paint without rebuilding navigation.
    function setSummary(id,value){
      if(!value||!states.includes(value.state)||typeof value.label!=='string'||value.text!=null&&typeof value.text!=='string')throw new TypeError('invalid cached scope summary');
      if(destroyed||!byId.has(id))return false;
      const record=byId.get(id),targets=[record,...(record.allocation?.embedded?[record.allocation]:[])];
      for(const target of targets){target.scope={...target.scope,summary:{...value}};target.brief.textContent=value.state==='current'?(root.PapyrusMarkdown?.summaryPlainText(document,value.text||'')??value.text??''):[value.label,value.text].filter(Boolean).join(': ');describeRegion(target);}
      return true;
    }
    space.controller={layout,snapshot,setZoom,focusRegion,fit:fitLibrary,setMatches,setSummary,focusItem,navigator,destroy(){if(destroyed)return;destroyed=true;if(pinFrame!==null)view.cancelAnimationFrame?.(pinFrame);if(panFrame!==null)view.cancelAnimationFrame?.(panFrame);pinFrame=null;panFrame=null;pendingPan=false;moving.clear();navigator.controller.destroy();observer?.disconnect();view.removeEventListener?.('resize',resize);listeners.forEach(([target,type,callback,settings])=>target.removeEventListener(type,callback,settings));headings.forEach(heading=>heading.controller.destroy());records.forEach(record=>record.actionOverlay?.controller.destroy());documents.forEach(row=>{row.item?.controller?.destroy?.();if(row.lazy){row.item?.remove();row.item=null;}});}};
    return space;
  }

  // REQ-PAP-357 / DET-PAP-350: direct full-document owner with canonical
  // navigation. Authored HTML is isolated data, never application chrome.
  function documentView(options={}){
    const S=root.PapyrusSignal,document=options.document||root.document,n=(tag,data)=>S.node(tag,{document,...data});
    if(typeof options.id!=='string'||!options.id.trim()||typeof options.title!=='string'||!options.title.trim()||typeof options.html!=='string'||typeof options.onReturn!=='function')throw new TypeError('documentView requires stable identity, complete source and Return');
    let destroyed=false;const back=S.button({document,text:options.returnLabel||'Return to Library',onClick:event=>{if(!destroyed)options.onReturn(event);}});
    const frame=n('iframe',{className:'document-view__frame',attributes:{sandbox:'',title:options.title}});
    frame.srcdoc='<meta http-equiv="Content-Security-Policy" content="default-src &apos;none&apos;; style-src &apos;unsafe-inline&apos;; img-src data: blob:; font-src data:; base-uri &apos;none&apos;; form-action &apos;none&apos;">'+inertHTML(options.html);
    const heading=n('div',{content:[n('h1',{text:options.title}),...(options.caption?[n('p',{className:'caption',text:options.caption})]:[])]}),view=n('section',{className:'document-view',attributes:{'aria-label':'Document: '+options.title,'data-document-id':options.id},content:[S.pageHeader({document,heading,actions:back}),frame]});
    view.controller={destroy(){destroyed=true;back.disabled=true;}};return view;
  }

  // REQ-PAP-357 / DET-PAP-350: complete cached text, independent of miniature size.
  function insightPanel(options={}){
    const S=root.PapyrusSignal,document=options.document||root.document,n=(tag,data)=>S.node(tag,{document,...data}),presentation=options.presentation||'inline',labels=options.labels||{};
    if(!['inline','popover','slideout','region'].includes(presentation))throw new TypeError('unsupported insight presentation');
    const slideout=presentation==='slideout',popup=presentation!=='inline',states=['current','pending','stale','partial','empty','unavailable','failed','disabled','not_configured','ineligible'];let anchor=null,connection=null,pinned=false,item=null,origin=null,restoring=false,destroyed=false;
    const panel=popup?S.floatingPanel({document,...(slideout?{presentation:'attached'}:{}),...(presentation==='region'?{tone:'linked'}:{}),hidden:true,role:'region',className:'insight-panel insight-panel--'+presentation,attributes:{'aria-label':labels.region||'Summary',tabindex:'-1'}}):n('aside',{className:'insight-panel insight-panel--inline',attributes:{role:'region','aria-label':labels.region||'Summary','aria-live':'polite','aria-atomic':'true'}});
    function place(){
      if(!popup||panel.hidden||!anchor?.getBoundingClientRect)return;
      const view=document.defaultView||root,width=view.innerWidth||root.innerWidth||1024,height=view.innerHeight||root.innerHeight||768;
      const inset=parseFloat(view.getComputedStyle?.(panel).getPropertyValue('--space-content'))||16;
      const boundary=options.boundary?.getBoundingClientRect?.()||{left:0,right:width,top:0,bottom:height};const box=anchor.getBoundingClientRect();
      const left=Math.max(inset,boundary.left+inset),right=Math.min(width-inset,boundary.right-inset),top=Math.max(inset,boundary.top+inset),bottom=Math.min(height-inset,boundary.bottom-inset);
      panel.style.maxWidth=Math.max(0,right-left)+'px';panel.style.maxHeight=Math.max(0,bottom-top)+'px';
      if(slideout){
        panel.style.width='';const preferred=panel.getBoundingClientRect().width||320,gap=parseFloat(view.getComputedStyle?.(panel).getPropertyValue('--stroke-structural'))||1;
        const rightSpace=Math.max(0,right-box.right-gap),leftSpace=Math.max(0,box.left-gap-left),side=rightSpace>=preferred?'right':leftSpace>=preferred?'left':rightSpace>=leftSpace?'right':'left';
        const available=side==='right'?rightSpace:leftSpace;panel.style.width=Math.max(1,Math.min(preferred,available))+'px';panel.dataset.side=side;
        const size=panel.getBoundingClientRect();const drawer=panel.querySelector('.insight-panel__drawer');if(drawer)drawer.style.maxHeight=Math.max(1,bottom-top)+'px';panel.style.left=(side==='right'?box.right+gap:box.left-gap-size.width)+'px';panel.style.top=Math.max(top,Math.min(box.top,bottom-size.height))+'px';return;
      }
      if(presentation==='region'){
        const gap=parseFloat(view.getComputedStyle?.(panel).getPropertyValue('--space-related'))||8;
        const natural=panel.getBoundingClientRect(),below=Math.max(0,bottom-box.bottom-gap),above=Math.max(0,box.top-gap-top);
        const side=below>=natural.height?'below':above>=natural.height?'above':below>=above?'below':'above';
        const available=side==='below'?below:above;
        panel.style.maxHeight=Math.max(1,available||bottom-top)+'px';panel.dataset.side=side;
        const size=panel.getBoundingClientRect(),y=side==='below'?box.bottom+gap:box.top-gap-size.height;
        panel.style.left=Math.max(left,Math.min(box.left,right-size.width))+'px';
        panel.style.top=Math.max(top,Math.min(y,bottom-size.height))+'px';return;
      }
      const size=panel.getBoundingClientRect();
      const beside=box.right+inset+size.width<=right?box.right+inset:box.left-inset-size.width>=left?box.left-inset-size.width:Math.min(box.left,right-size.width);
      const below=!pinned&&box.bottom+inset+size.height<=bottom;
      panel.style.left=Math.max(left,Math.min(below?box.left:beside,right-size.width))+'px';panel.style.top=Math.max(top,Math.min(below?box.bottom+inset:box.top,bottom-size.height))+'px';
    }
    function render(){
      if(!item){panel.replaceChildren(S.card({document,framed:false,title:labels.emptyTitle||'Explore your library',supporting:labels.emptyDetail||'Focus a preview or choose its Summary action to read more.'}));return;}
      const summary=item.summary||{state:'not_configured',label:labels.notConfigured||'Summary not configured',text:null};
      const state=S.badge({document,text:summary.label,variant:['failed','unavailable'].includes(summary.state)?'error':'outline'});
      const close=presentation==='region'?null:S.iconButton({document,symbol:'close',tooltip:true,label:labels.close||'Dismiss summary',onClick:()=>dismiss()});
      const open=!slideout&&options.onOpen?S.button({document,text:item.kind==='folder'?(labels.openFolder||'Open folder'):(labels.openDocument||'Open document'),onClick:()=>options.onOpen(item)}):null;
      const text=summary.text?[S.summaryText({document,text:summary.text})]:[];if(text.length)text[0].classList.add('insight-panel__text');
      const region=presentation==='region',countLabel=region?(item.query.trim()?item.matches+' of '+item.count+' documents match':item.count+' '+(item.count===1?'document':'documents')):null;
      const count=region?S.badge({document,variant:'info',className:'insight-panel__count',text:item.query.trim()?item.matches+' of '+item.count:String(item.count),attributes:{'aria-label':countLabel}}):null;
      const header=region?S.pageHeader({document,heading:n('h2',{text:item.title}),badge:count}):null;
      const card=S.card({document,framed:slideout,...(region?{title:null,supporting:null}:slideout?{title:item.kind==='document'?null:item.title,supporting:summary.state==='current'?null:state}:{title:item.title,supporting:[state,...(item.context?[n('span',{text:item.context})]:[]),...(item.model?[n('span',{text:item.model})]:[])]}),content:[...(region?[header,...(summary.state!=='current'?[state]:[])]:[]),...text],actions:!region&&(!slideout||pinned)?S.actionGroup({document,actions:[open,close].filter(Boolean)}):null});panel.replaceChildren(slideout?n('div',{className:'insight-panel__drawer',content:card}):card);
      if(slideout)panel.setAttribute('aria-label',(labels.region||'Summary')+': '+item.title);
      panel.dataset.itemId=item.id;panel.dataset.summaryState=summary.state;panel.dataset.pinned=String(pinned);place();
    }
    function clear(){if(connection)delete connection.dataset.insightConnected;connection=null;item=null;anchor=null;origin=null;pinned=false;delete panel.dataset.itemId;delete panel.dataset.summaryState;delete panel.dataset.pinned;if(popup)panel.hidden=true;render();options.onChange?.(null);}
    function dismiss(){const invoking=origin;clear();restoring=true;try{if(invoking?.isConnected!==false)invoking?.focus?.({preventScroll:true});}finally{restoring=false;}options.onDismiss?.();}
    function show(value,state={}){
      if(!value?.id||!value.title||!['document','folder','directory','context'].includes(value.kind))throw new TypeError('invalid insight item');
      const summary=value.summary;if(summary!=null&&(!states.includes(summary.state)||typeof summary.label!=='string'||(summary.text!=null&&typeof summary.text!=='string')))throw new TypeError('invalid insight summary');
      if(presentation==='region'&&(value.kind!=='folder'||!Number.isInteger(value.count)||value.count<0||!Number.isInteger(value.matches)||value.matches<0||value.matches>value.count||typeof value.query!=='string'))throw new TypeError('region insight requires complete folder counts/query');
      if(state.connectionTarget!=null&&state.connectionTarget.nodeType!==1)throw new TypeError('region insight connection must be an Element');
      if(destroyed||restoring||(popup&&pinned&&!state.pinned))return;
      if(connection)delete connection.dataset.insightConnected;connection=presentation==='region'?state.connectionTarget||null:null;if(connection)connection.dataset.insightConnected='true';
      item={...value,...(presentation==='region'&&summary?{summary:{...summary}}:{})};anchor=state.anchor||null;origin=state.returnFocus||anchor;pinned=Boolean(state.pinned);panel.hidden=false;render();options.onChange?.(item.id);if(popup&&pinned)panel.focus({preventScroll:true});
    }
    function escape(event){if(event.key==='Escape'&&item){event.preventDefault();dismiss();}}
    function leave(event){if(presentation==='region'){if(!origin?.contains?.(event.relatedTarget))clear();return;}if(popup&&!pinned&&!panel.contains(event.relatedTarget)&&!anchor?.contains?.(event.relatedTarget)&&!panel.contains(document.activeElement)&&!anchor?.contains?.(document.activeElement))clear();}
    panel.addEventListener('pointerleave',leave);(popup?document:panel).addEventListener('keydown',escape);
    const view=document.defaultView||root;view.addEventListener?.('resize',place);
    panel.controller={show,clear,dismiss,leave,place,get item(){return presentation==='region'&&item?{...item,summary:item.summary?{...item.summary}:item.summary}:item;},get pinned(){return pinned;},destroy(){if(destroyed)return;clear();destroyed=true;view.removeEventListener?.('resize',place);panel.removeEventListener('pointerleave',leave);(popup?document:panel).removeEventListener('keydown',escape);}};
    render();return panel;
  }
  // REQ-PAP-357 / DET-PAP-350: one compact folder navigation region.
  function folderStrip(options={}) {
    const S=root.PapyrusSignal,document=options.document||root.document,n=(tag,data)=>S.node(tag,{document,...data});
    const items=options.items;
    if(!options.title||!Array.isArray(items)||items.some(item=>!item?.id||!item.title||!Number.isInteger(item.count)||item.count<0)||new Set(items.map(item=>item.id)).size!==items.length)throw new TypeError('folderStrip requires unique folders and non-negative counts');
    const buttons=[];
    const strip=n('nav',{className:'folder-strip',attributes:{'aria-label':options.title},content:items.map(item=>{
      const open=S.button({document,variant:'quiet',content:[S.materialIcon({document,symbol:'folder'}),n('span',{text:item.title}),S.badge({document,text:String(item.count),variant:'outline'})],attributes:{'aria-label':'Open folder: '+item.title,'data-folder-id':item.id},onClick:()=>options.onOpen?.(item)});
      buttons.push(open);
      if(options.onInspect){open.addEventListener('pointerenter',event=>{if(event.pointerType!=='touch')options.onInspect(item,event);});open.addEventListener('focus',event=>options.onInspect(item,event));}
      if(options.onInspectEnd){open.addEventListener('pointerleave',event=>options.onInspectEnd(item,event));open.addEventListener('blur',event=>options.onInspectEnd(item,event));}
      const summary=options.onShowSummary?S.iconButton({document,symbol:'info',label:'Read summary: '+item.title,onClick:event=>options.onShowSummary(item,event)}):null;
      return n('div',{className:'folder-strip__item',content:S.actionGroup({document,actions:[open,summary].filter(Boolean)})});
    })});
    function key(event){const index=buttons.indexOf(event.target);if(index<0)return;let next;if(event.key==='Home')next=0;else if(event.key==='End')next=buttons.length-1;else if(event.key==='ArrowLeft'||event.key==='ArrowRight'){const rtl=document.defaultView?.getComputedStyle?.(strip).direction==='rtl';next=Math.max(0,Math.min(buttons.length-1,index+((event.key==='ArrowRight')!==rtl?1:-1)));}else return;event.preventDefault();buttons[next]?.focus({preventScroll:true});buttons[next]?.scrollIntoView?.({block:'nearest',inline:'nearest'});}
    strip.addEventListener('keydown',key);strip.controller={destroy(){strip.removeEventListener('keydown',key);}};return strip;
  }

  // REQ-PAP-357 / DET-PAP-350: depth is scope; camera zoom never changes local Card anatomy.
  function previewSpace(options={}) {
    const S=root.PapyrusSignal,document=options.document||root.document,n=(tag,data)=>S.node(tag,{document,...data}),labels=options.labels||{};
    let scope,items=[],collection=null,plane=null,destroyed=false,zoom=1,panX=0,panY=0,focusedId=null,beforeFocus=null;
    const ancestors=[],pointers=new Map();let drag=null;
    const heading=n('h2',{className:'heading'}),count=n('span',{className:'caption'}),readout=n('span',{className:'caption',attributes:{'aria-live':'polite'}});
    const viewport=n('div',{className:'preview-space__viewport',attributes:{tabindex:'0','aria-label':labels.canvas||'Document space. Pinch or Control-scroll to zoom; drag the background to pan.'}});
    const camera=n('div',{className:'preview-space__camera'});viewport.append(camera);
    const toolbar=S.pageHeader({document,heading,extra:count,actions:S.actionGroup({document,actions:[
      S.iconButton({document,symbol:'remove',label:labels.zoomOut||'Zoom out',onClick:()=>setZoom(zoom/1.2)}),readout,
      S.iconButton({document,symbol:'add',label:labels.zoomIn||'Zoom in',onClick:()=>setZoom(zoom*1.2)}),
      S.iconButton({document,symbol:'center_focus_strong',label:labels.fit||'Fit library',onClick:fit})
    ]})});
    const space=n('section',{className:'preview-space',attributes:{'aria-label':labels.region||'Spatial library'},content:[toolbar,viewport]});
    const view=document.defaultView||root,reduced=()=>Boolean(view.matchMedia?.('(prefers-reduced-motion: reduce)').matches);
    const token=name=>parseFloat(view.getComputedStyle?.(space).getPropertyValue(name))||0;
    const controls=()=>items.map(item=>item.querySelector('.preview-surface'));
    // Measure the local plane, including while a depth transition is in flight.
    function localBounds(control){
      if(!Number.isFinite(control.offsetWidth)||!Number.isFinite(control.offsetHeight))return null;
      let left=0,top=0,node=control;
      while(node&&node!==plane){left+=node.offsetLeft||0;top+=node.offsetTop||0;node=node.offsetParent;}
      return {left,top,right:left+control.offsetWidth,bottom:top+control.offsetHeight,width:control.offsetWidth,height:control.offsetHeight};
    }
    function snapshot(){return {zoom,panX,panY,focusedId,activeId:controls().find(control=>control===document.activeElement)?.dataset.nodeId||null};}
    function project(){
      camera.style.transform=`translate3d(${panX}px, ${panY}px, 0px) scale3d(${zoom}, ${zoom}, ${zoom})`;
      readout.textContent=Math.round(zoom*100)+'%';space.dataset.zoom=String(zoom);space.dataset.focusedId=focusedId||'';
      items.forEach(item=>{const other=Boolean(focusedId&&item.querySelector('.preview-surface').dataset.nodeId!==focusedId);item.inert=other;item.dataset.focusContext=String(other);if(other)item.setAttribute('aria-hidden','true');else item.removeAttribute('aria-hidden');});
      options.onCameraChange?.(snapshot());
    }
    function setZoom(value){if(destroyed)return;if(!Number.isFinite(value)||value<=0)throw new TypeError('zoom must be positive and finite');zoom=value;project();}
    function fit(){
      if(destroyed)return;focusedId=null;beforeFocus=null;project();
      const v=viewport.getBoundingClientRect?.(),rects=controls().map(localBounds).filter(Boolean);
      if(v?.width&&v.height&&rects.length){
        const left=Math.min(...rects.map(r=>r.left)),right=Math.max(...rects.map(r=>r.right)),top=Math.min(...rects.map(r=>r.top)),bottom=Math.max(...rects.map(r=>r.bottom));
        zoom=Math.min(1.6,(v.width-2*token('--space-content'))/(right-left),(v.height-2*token('--space-content'))/(bottom-top));panX=(v.width/2-(left+right)/2)*zoom;panY=(v.height/2-(top+bottom)/2)*zoom;
      }else{zoom=1;panX=0;panY=0;}
      project();
    }
    function restore(value){
      if(!value||!Number.isFinite(value.zoom)||value.zoom<=0||!Number.isFinite(value.panX)||!Number.isFinite(value.panY)||!('focusedId'in value)||!('activeId'in value))throw new TypeError('invalid preview space snapshot');
      const ids=controls().map(control=>control.dataset.nodeId);
      if((value.focusedId!=null&&!ids.includes(value.focusedId))||(value.activeId!=null&&!ids.includes(value.activeId)))throw new TypeError('snapshot targets another scope');
      zoom=value.zoom;panX=value.panX;panY=value.panY;focusedId=value.focusedId;project();controls().find(control=>control.dataset.nodeId===value.activeId)?.focus({preventScroll:true});
    }
    function focusItem(id){
      if(destroyed)return false;const control=controls().find(control=>control.dataset.nodeId===id);if(!control)return false;
      beforeFocus=snapshot();const r=localBounds(control),v=viewport.getBoundingClientRect?.();
      if(r&&v&&v.width&&v.height){const localX=r.left+r.width/2-v.width/2,localY=r.top+r.height/2-v.height/2;const next=Math.min(3,Math.max(1,(v.height-2*token('--space-section'))/r.height));zoom=next;panX=-localX*zoom-(v.width>600?v.width*.12:0);panY=-localY*zoom;}
      else zoom=2;
      focusedId=id;project();control.focus({preventScroll:true});return true;
    }
    function configure(value){
      if(destroyed)return;const nextScope=value.scope,nextItems=value.items,transition=value.transition||'none';
      if(!nextScope?.id||!nextScope.title||!Array.isArray(nextItems)||!['none','forward','back'].includes(transition))throw new TypeError('invalid preview space scope');
      // Validate before changing active authority or the retained parent plane.
      const nextCollection=S.previewCollection({document,layout:'grid',title:nextScope.title,items:nextItems});
      nextCollection.querySelector('.page-header').remove();
      if(plane){
        collection.controller.destroy();
        if(transition==='forward'&&scope.id!==nextScope.id){plane.inert=true;plane.setAttribute('aria-hidden','true');plane.classList.add('preview-space__plane--ancestor');ancestors.push({plane,scope});}
        else plane.remove();
      }
      if(transition==='back'){const index=ancestors.findIndex(entry=>entry.scope.id===nextScope.id);if(index>=0)ancestors.splice(index).forEach(entry=>entry.plane.remove());}
      scope={id:nextScope.id,title:nextScope.title};items=nextItems;collection=nextCollection;
      plane=n('div',{className:'preview-space__plane',attributes:{'data-scope-id':scope.id},content:collection});camera.append(plane);
      ancestors.forEach((entry,index)=>entry.plane.style.setProperty('--preview-space-level',String(ancestors.length-index)));
      heading.textContent=scope.title;count.textContent=items.length+' '+(labels.documents||'documents');space.dataset.scopeId=scope.id;
      viewport.hidden=items.length===0;
      toolbar.querySelectorAll('button').forEach(control=>control.disabled=items.length===0);
      space.dataset.transition=reduced()?'none':transition;focusedId=null;beforeFocus=null;zoom=1;panX=0;panY=0;project();
      if(value.restore)restore(value.restore);
    }
    function key(event){
      if(event.target?.closest?.('input,textarea,select,[contenteditable=true]'))return;
      if(event.key==='+'||event.key==='='){event.preventDefault();setZoom(zoom*1.2);}
      else if(event.key==='-'){event.preventDefault();setZoom(zoom/1.2);}
      else if(event.key==='Home'&&event.target===viewport){event.preventDefault();fit();}
      else if(event.key==='Escape'&&focusedId){event.preventDefault();const prior=beforeFocus,id=focusedId;focusedId=null;beforeFocus=null;if(prior)restore({...prior,focusedId:null,activeId:id});else fit();options.onExitFocus?.(id);}
    }
    function wheel(event){if(event.ctrlKey||event.metaKey){event.preventDefault();setZoom(zoom*Math.exp(-event.deltaY/400));}else{event.preventDefault();panX-=event.deltaX;panY-=event.deltaY;project();}}
    function distance(){const values=[...pointers.values()];return values.length===2?Math.hypot(values[0].x-values[1].x,values[0].y-values[1].y):null;}
    function down(event){
      if(event.button!==0||event.isPrimary===false&&event.pointerType!=='touch')return;
      pointers.set(event.pointerId,{x:event.clientX,y:event.clientY});
      if(pointers.size===2){drag={distance:distance(),zoom};pointers.forEach((_value,id)=>viewport.setPointerCapture?.(id));event.preventDefault();}
      else if(!event.target.closest?.('button,a,input,textarea,select')){drag={x:event.clientX,y:event.clientY,panX,panY};viewport.setPointerCapture?.(event.pointerId);}
    }
    function move(event){
      if(!pointers.has(event.pointerId))return;pointers.set(event.pointerId,{x:event.clientX,y:event.clientY});
      if(drag?.distance&&pointers.size===2){event.preventDefault();setZoom(drag.zoom*distance()/drag.distance);}
      else if(drag&&pointers.size===1){panX=drag.panX+event.clientX-drag.x;panY=drag.panY+event.clientY-drag.y;project();}
    }
    function up(event){pointers.delete(event.pointerId);if(viewport.hasPointerCapture?.(event.pointerId))viewport.releasePointerCapture(event.pointerId);drag=null;}
    space.addEventListener('keydown',key);viewport.addEventListener('wheel',wheel,{passive:false});viewport.addEventListener('pointerdown',down);viewport.addEventListener('pointermove',move);viewport.addEventListener('pointerup',up);viewport.addEventListener('pointercancel',up);
    space.controller={viewport,camera,configure,snapshot,setZoom,fit,focusItem,restore,destroy(){destroyed=true;collection?.controller.destroy();pointers.clear();space.removeEventListener('keydown',key);viewport.removeEventListener('wheel',wheel);viewport.removeEventListener('pointerdown',down);viewport.removeEventListener('pointermove',move);viewport.removeEventListener('pointerup',up);viewport.removeEventListener('pointercancel',up);}};
    configure({scope:options.scope,items:options.items});return space;
  }

  function referenceGraph(options={}){
    const S=root.PapyrusSignal,L=root.PapyrusReferenceLayout,document=options.document||root.document,n=(tag,data)=>S.node(tag,{document,...data}),labels=options.labels||{},uid=++nextId;
    let nodes=options.nodes||[],edges=options.edges||[],roots=options.roots||[],visible,arranged,planeSize,scale=1,destroyed=false,expanded=new Set();
    const manualPositions=new Map();let drag=null,hoveredId=null,focusedId=null;
    const versionBadge=options.versionBadge||(()=>null),status=e=>L.referenceStatus(e,nodes);
    const graph=n('section',{className:'rg-graph-view',attributes:{'aria-label':labels.graph||'Reference graph'}});
    const scopeCopy=n('span',{className:'visually-hidden',attributes:{'aria-live':'polite','data-scope-copy':''}});
    const feedback=n('div',{className:'rg-feedback',attributes:{'aria-live':'polite'}});
    const plane=n('div',{className:'rg-plane'}),extent=n('div',{className:'rg-extent',content:plane});
    const viewport=S.scrollRegion({document,fill:true,className:'rg-viewport',content:extent,attributes:{tabindex:'0','aria-label':labels.canvas||'Reference graph canvas. Scroll to explore.'}});
    const zoomLabel=n('span',{className:'caption',attributes:{'aria-live':'polite'}});
    const zoomOut=S.iconButton({document,symbol:'remove',label:labels.zoomOut||'Zoom out',title:labels.zoomOut||'Zoom out',onClick:()=>setScale(Math.max(.5,scale-.1))});
    const zoomIn=S.iconButton({document,symbol:'add',label:labels.zoomIn||'Zoom in',onClick:()=>setScale(Math.min(1.5,scale+.1))});
    const fitButton=S.iconButton({document,symbol:'center_focus_strong',label:labels.fit||'Fit graph',title:labels.fit||'Fit graph',onClick:()=>fitGraph()});
    const resetButton=S.iconButton({document,symbol:'replay',label:labels.reset||'Reset layout',title:labels.reset||'Reset layout',onClick:()=>resetLayout()});
    const toolbar=S.actionGroup({document,actions:[zoomOut,zoomIn,fitButton,resetButton]});graph.append(toolbar,scopeCopy,feedback,viewport);
    const svg=document.createElementNS('http://www.w3.org/2000/svg','svg');svg.classList.add('rg-edges');svg.setAttribute('aria-label',labels.connections||'Document reference connections');
    const defs=document.createElementNS(svg.namespaceURI,'defs'),marker=document.createElementNS(svg.namespaceURI,'marker');
    const markerId=uid===1?'reference-arrow':'reference-arrow-'+uid,parkedId=markerId+'-parked';
    marker.id=markerId;for(const [key,value] of Object.entries({viewBox:'0 0 10 10',refX:'10',refY:'5',markerWidth:'5',markerHeight:'5',orient:'auto-start-reverse'}))marker.setAttribute(key,value);
    const arrow=document.createElementNS(svg.namespaceURI,'path');arrow.setAttribute('d','M 0 0 L 10 5 L 0 10 z');arrow.classList.add('rg-arrow');marker.append(arrow);defs.append(marker);
    const parked=marker.cloneNode(true);parked.id=parkedId;parked.querySelector('path').classList.add('rg-arrow--parked');defs.append(parked);svg.append(defs);
    const controls=new Map(),paths=[];
    const tooltip=S.tooltip({document,id:uid===1?'reference-provenance-tooltip':'reference-provenance-tooltip-'+uid});document.body.append(tooltip);
    const hideTooltip=()=>S.tooltip.configure(tooltip,{text:'',hidden:true});
    const escape=event=>{if(event.key==='Escape'){hideTooltip();finishDrag(true);}};document.addEventListener('keydown',escape);viewport.addEventListener('scroll',hideTooltip);
    function showTooltip(hit,text,event){
      S.tooltip.configure(tooltip,{text,hidden:false});const tip=tooltip.getBoundingClientRect();
      const pointer=Number.isFinite(event.clientX)&&Number.isFinite(event.clientY);
      const position=pointer?{left:Math.max(8,Math.min(event.clientX+12,root.innerWidth-tip.width-8)),top:Math.max(8,Math.min(event.clientY+12,root.innerHeight-tip.height-8)),side:'below'}:
        root.PapyrusActionTooltip.placementFor(hit.getBoundingClientRect(),tip,{width:root.innerWidth,height:root.innerHeight});
      Object.assign(tooltip.style,{position:'fixed',left:position.left+'px',top:position.top+'px'});S.tooltip.configure(tooltip,{side:position.side});
    }
    function drawEdges(){
      if(destroyed||!graph.isConnected||viewport.clientWidth===0)return;
      hideTooltip();svg.replaceChildren(defs);paths.length=0;
      plane.querySelectorAll('.rg-mini').forEach(slot=>slot.querySelector('iframe').style.transform=`scale(${slot.clientWidth/720})`);
      svg.setAttribute('viewBox',`0 0 ${planeSize.width} ${planeSize.height}`);
      const bounds=id=>{const node=arranged.nodes.find(n=>n.id===id),r=(controls.get(id).matches('.card')?controls.get(id):controls.get(id).querySelector('.card')).getBoundingClientRect(),p=plane.getBoundingClientRect(),factor=p.width/planeSize.width;return {...node,x:(r.left-p.left)/factor,y:(r.top-p.top)/factor,width:r.width/factor,height:r.height/factor};};
      const port=(node,c,towards)=>{const vx=towards.x-c.x,vy=towards.y-c.y,t=Math.min(node.width/2/Math.abs(vx||.001),node.height/2/Math.abs(vy||.001));return {x:c.x+vx*t,y:c.y+vy*t};};
      for(const edge of visible.edges){
        const from=bounds(edge.source),to=bounds(edge.target),a=L.center(from),b=L.center(to),dx=b.x-a.x,dy=b.y-a.y,length=Math.hypot(dx,dy)||1;
        const reciprocal=visible.edges.some(e=>e.source===edge.target&&e.target===edge.source),control={x:(a.x+b.x)/2-dy/length*42,y:(a.y+b.y)/2+dx/length*42};
        const start=port(from,a,reciprocal?control:b),end=port(to,b,reciprocal?control:a);
        const path=document.createElementNS(svg.namespaceURI,'path');path.classList.add('rg-edge');Object.assign(path.dataset,{source:edge.source,target:edge.target,status:status(edge),usage:edge.usage});
        let route=`M ${start.x} ${start.y} ${reciprocal?`Q ${control.x} ${control.y}`:'L'} ${end.x} ${end.y}`;
        if(edge.source===edge.target){const x=from.x+from.width,y=from.y;route=`M ${x} ${y+from.height*.35} C ${x+60} ${y-60} ${x+60} ${y+from.height+60} ${x} ${y+from.height*.65}`;}
        path.setAttribute('d',route);path.setAttribute('marker-end',`url(#${edge.usage==='parked'?parkedId:markerId})`);svg.append(path);paths.push(path);
        if(status(edge)==='outdated'||edge.resolution){
          let text=(labels.lastUsed||(text=>'Last used: '+text))(edge.accessedLabel||versionBadge({version_state:edge.accessed_version_state,version:edge.accessedVersion})?.text||edge.accessedVersion||labels.unknown||'Unknown version');
          if(edge.resolution){const key=edge.resolution==='available'?'missingVersion':edge.resolution==='missing'?'missingTarget':edge.resolution==='ambiguous'?'ambiguousTarget':edge.resolution==='unknown'?'unknown':null;if(key)text+=' · '+(labels[key]||({missingVersion:'Exact referenced version unavailable; opens an available version',missingTarget:'Referenced document unavailable',ambiguousTarget:'Conflicting document proofs; reference unresolved',unknown:'Version unknown'}[key]));}
          const hit=document.createElementNS(svg.namespaceURI,'path');hit.classList.add('rg-edge-hit');hit.setAttribute('d',route);hit.setAttribute('tabindex','0');hit.setAttribute('role','img');
          hit.setAttribute('aria-label',from.title+' references '+to.title+'. '+text);hit.setAttribute('aria-describedby',tooltip.id);
          for(const eventName of ['pointerenter','pointermove','focus'])hit.addEventListener(eventName,event=>showTooltip(hit,text,event));
          for(const eventName of ['pointerleave','blur'])hit.addEventListener(eventName,hideTooltip);svg.append(hit);
        }
      }
      highlight();
    }
    // REQ-PAP-338 / DET-PAP-333: arrangement is controller-local and never edits content.
    function sizePlane(){
      planeSize={width:Math.max(1080,...arranged.nodes.map(n=>n.x+n.width+80)),height:Math.max(720,...arranged.nodes.map(n=>n.y+n.height+80))};
      Object.assign(plane.style,{width:planeSize.width+'px',height:planeSize.height+'px'});
      extent.style.width=planeSize.width*scale+'px';extent.style.height=planeSize.height*scale+'px';
    }
    function finishDrag(cancel=false){
      if(!drag)return;const current=drag;drag=null;
      if(cancel&&current.moved){Object.assign(current.node,current.origin);Object.assign(current.slot.style,{left:current.node.x+'px',top:current.node.y+'px'});sizePlane();drawEdges();}
      if(!cancel&&current.moved)manualPositions.set(current.node.id,{x:current.node.x,y:current.node.y});
      current.slot.removeEventListener('pointermove',current.move);current.slot.removeEventListener('pointerup',current.up);current.slot.removeEventListener('pointercancel',current.cancel);current.slot.removeEventListener('lostpointercapture',current.cancel);
      if(current.slot.hasPointerCapture?.(current.pointerId))current.slot.releasePointerCapture(current.pointerId);
    }
    function draggable(slot,node){
      let suppressClick=false;
      slot.addEventListener('click',event=>{if(suppressClick){event.preventDefault();event.stopImmediatePropagation();suppressClick=false;}},true);
      slot.addEventListener('pointerdown',event=>{
        if(event.button!==0||event.isPrimary===false)return;
        const action=event.target.closest('button,a,input,select,textarea');
        if(action&&!action.classList.contains('rg-node-control'))return;
        finishDrag(true);suppressClick=false;
        const state={slot,node,pointerId:event.pointerId,origin:{x:node.x,y:node.y},start:{x:event.clientX,y:event.clientY},moved:false};drag=state;
        state.move=move=>{
          if(move.pointerId!==state.pointerId)return;
          const dx=move.clientX-state.start.x,dy=move.clientY-state.start.y;
          if(!state.moved&&Math.hypot(dx,dy)<5)return;
          if(!state.moved)slot.setPointerCapture(state.pointerId);
          state.moved=true;suppressClick=true;move.preventDefault();
          node.x=Math.max(0,state.origin.x+dx/scale);node.y=Math.max(0,state.origin.y+dy/scale);
          Object.assign(slot.style,{left:node.x+'px',top:node.y+'px'});sizePlane();drawEdges();
        };
        state.up=up=>{if(up.pointerId===state.pointerId)finishDrag();};
        state.cancel=cancel=>{if(cancel.pointerId===state.pointerId)finishDrag(true);};
        slot.addEventListener('pointermove',state.move);slot.addEventListener('pointerup',state.up);slot.addEventListener('pointercancel',state.cancel);slot.addEventListener('lostpointercapture',state.cancel);

      });
    }
    function highlight(){
      const id=hoveredId||focusedId,neighbors=new Set(id?[id]:[]);
      plane.dataset.highlighted=String(Boolean(id));
      paths.forEach(path=>{
        const incident=path.dataset.source===id||path.dataset.target===id;
        path.dataset.incident=String(incident);
        if(incident){neighbors.add(path.dataset.source);neighbors.add(path.dataset.target);}
      });
      for(const [nodeId,control] of controls)control.closest('.rg-node').dataset.neighbor=String(neighbors.has(nodeId));
    }
    function rebuild(){
      finishDrag(true);hoveredId=null;focusedId=null;
      arranged=L.arrange(visible.nodes.map(node=>node.kind==='directory'?{...node,height:Math.max(node.height||0,node.available===false?232:168)}:node),visible.edges);planeSize={width:Math.max(1080,...arranged.nodes.map(n=>n.x+n.width+80)),height:Math.max(720,...arranged.nodes.map(n=>n.y+n.height+80))};
      for(const node of arranged.nodes)if(manualPositions.has(node.id))Object.assign(node,manualPositions.get(node.id));
      sizePlane();
      plane.replaceChildren(svg);controls.clear();Object.assign(plane.style,{width:planeSize.width+'px',height:planeSize.height+'px'});
      for(const node of arranged.nodes){
        const record=nodes.find(n=>n.id===node.id)||node;
        const canExpand=typeof record.can_expand_incoming==='boolean'?record.can_expand_incoming&&!expanded.has(node.id):L.expandIncoming(visible,nodes,edges,node.id).nodes.length>visible.nodes.length;
        const slot=S.referencePreview({document,...node,versionBadge:node.kind==='document'?versionBadge(node):null,labels,canExpandIncoming:canExpand,
          onOpen:()=>options.onOpen?.(nodes.find(n=>n.id===node.id)),onReplaceDirectory:()=>options.onReplaceDirectory?.(nodes.find(n=>n.id===node.id)),onExpandIncoming:()=>expand(node.id)});
        Object.assign(slot.style,{left:node.x+'px',top:node.y+'px',width:node.width+'px',height:node.height+'px'});
        const button=slot.querySelector('[data-node-id]');controls.set(node.id,button);plane.append(slot);draggable(slot,node);
        slot.addEventListener('pointerenter',()=>{hoveredId=node.id;highlight();});
        slot.addEventListener('pointerleave',()=>{if(hoveredId===node.id)hoveredId=null;highlight();});
        slot.addEventListener('focusin',()=>{focusedId=node.id;highlight();});
        slot.addEventListener('focusout',event=>{if(!slot.contains(event.relatedTarget)&&focusedId===node.id)focusedId=null;highlight();});
      }
      setScale(scale);
    }
    function place(nextNodes,nextEdges){
      if(options.scoped){visible={nodes:[...nextNodes],edges:[...nextEdges]};return;}
      visible=L.workspaceGraph(nextNodes,nextEdges,roots);for(const id of expanded)visible=L.expandIncoming(visible,nextNodes,nextEdges,id);
    }
    function mergeSlice(extra){
      const seen=new Set(nodes.map(n=>n.id));
      for(const node of extra.nodes||[])if(!seen.has(node.id)){nodes.push(node);seen.add(node.id);}
      const have=new Set(edges.map(e=>e.source+'\0'+e.target+'\0'+(e.source_id||'')));
      for(const edge of extra.edges||[]){const key=edge.source+'\0'+edge.target+'\0'+(edge.source_id||'');if(!have.has(key))edges.push(edge);}
      for(const update of extra.updated||[]){const node=nodes.find(n=>n.id===update.id);if(node&&typeof update.can_expand_incoming==='boolean')node.can_expand_incoming=update.can_expand_incoming;}
      const ids=new Set([...visible.nodes.map(n=>n.id),...(extra.nodes||[]).map(n=>n.id)]);
      visible={nodes:nodes.filter(n=>ids.has(n.id)),edges:edges.filter(e=>ids.has(e.source)&&ids.has(e.target))};
    }
    async function expand(id){
      if(destroyed||!visible.nodes.some(n=>n.id===id&&n.kind==='document'))return;
      const node=nodes.find(n=>n.id===id);
      if(options.loadIncoming){
        let extra;try{extra=await options.loadIncoming(node,visible);}catch(error){options.onExpandError?.(error);return;}
        if(destroyed)return;expanded.add(id);mergeSlice(extra||{});rebuild();fitGraph();controls.get(id)?.focus();
      }else{expanded.add(id);visible=L.expandIncoming(visible,nodes,edges,id);rebuild();fitGraph();controls.get(id)?.focus();}
      scopeCopy.textContent=(labels.expanded||(title=>'Added documents referencing '+title+'.'))(node.title);options.onExpandIncoming?.(node,visible);
    }
    function configure(data={}){
      const nextNodes=data.nodes||nodes,nextEdges=data.edges||edges,nextRoots=data.roots||roots;L.validate(nextNodes,nextEdges);
      if(!Array.isArray(nextRoots)||nextRoots.some(id=>typeof id!=='string'))throw new TypeError('roots must be ids');
      if(data.roots&&JSON.stringify(nextRoots)!==JSON.stringify(roots))expanded.clear();nodes=nextNodes;edges=nextEdges;roots=nextRoots;
      place(nodes,edges);
      scopeCopy.textContent=labels.scope||'Hover a document, then + to reveal who references it.';rebuild();root.requestAnimationFrame(()=>fitGraph());
    }
    function setScale(value){
      if(!Number.isFinite(value)||value<.5||value>1.5)throw new TypeError('scale must be between .5 and 1.5');scale=value;
      plane.style.transform=`scale(${scale})`;extent.style.width=planeSize.width*scale+'px';extent.style.height=planeSize.height*scale+'px';
      zoomLabel.textContent=Math.round(scale*100)+'%';zoomOut.disabled=scale<=.5;zoomIn.disabled=scale>=1.5;drawEdges();
    }
    function fitGraph(){if(destroyed||viewport.clientWidth===0)return;setScale(Math.min(1.5,Math.max(.5,Math.min((viewport.clientWidth-32)/planeSize.width,(viewport.clientHeight-32)/planeSize.height))));viewport.scrollLeft=0;viewport.scrollTop=0;}
    function resetLayout(){if(destroyed)return;finishDrag(true);manualPositions.clear();rebuild();fitGraph();}
    const observer=new root.ResizeObserver(()=>fitGraph());// REQ-PAP-338 / DET-PAP-333: scrollbar content-box changes must retain manual zoom.
    observer.observe(viewport,{box:"border-box"});
    graph.controller={configure,fit:fitGraph,resetLayout,setScale,expandIncoming:expand,toolbar,feedback,expandedIds(){return [...expanded];},get projection(){return {nodes:[...visible.nodes],edges:[...visible.edges]};},get scale(){return scale;},destroy(){finishDrag(true);destroyed=true;observer.disconnect();document.removeEventListener('keydown',escape);viewport.removeEventListener('scroll',hideTooltip);tooltip.remove();toolbar.remove();graph.remove();}};
    configure({nodes,edges,roots});return graph;
  }
  root.PapyrusReferenceComponents=Object.freeze({referencePreview,referenceGraph,previewCollection,insightPanel,folderStrip,previewSpace,previewRegion,previewMap,previewFooter,previewOverlay,overviewNavigator,librarySpace,regionContents,documentView});
})(typeof window==='undefined'?globalThis:window);
