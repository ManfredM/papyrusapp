// REQ-PAP-359 / DET-PAP-352: domain data, never component anatomy.
(function(root,factory){
  const api=factory(typeof module==='object'&&module.exports?require('./i18n.js'):root.PapyrusI18n);
  if(typeof module==='object'&&module.exports)module.exports=api;
  else root.PapyrusLibraryWorkspace=api;
})(typeof window!=='undefined'?window:globalThis,function(i18n){
  'use strict';
  const preferenceKey='papyrus-library-workspace';
  // REQ-PAP-186 (issue #1487): folders nest at most five levels below the
  // library; the server (library_folders.rs) stays authoritative.
  const MAX_FOLDER_DEPTH=5;
  const copy=value=>JSON.parse(JSON.stringify(value));
  const validText=value=>typeof value==='string'&&value.trim().length>0;
  const languages=new Set(i18n.REGISTRY.map(entry=>entry.tag));
  function expectedLanguage(labels){
    if(Object.prototype.hasOwnProperty.call(labels,'synchronized')&&typeof labels.synchronized!=='boolean')throw new TypeError('Invalid summary synchronization');
    const language=Object.prototype.hasOwnProperty.call(labels,'language')?labels.language:i18n.DEFAULT_LOCALE;
    if(!languages.has(language))throw new TypeError('Invalid summary language');
    return language;
  }
  // REQ-PAP-355 / UT-PAP-653: synchronize only the active identity's existing
  // preparation policy; failure cannot publish a new UI language or consent.
  async function synchronizeLanguage(api,{identity,language,isCurrent}){
    expectedLanguage({language});
    if(!validText(identity)||typeof api!=='function'||typeof isCurrent!=='function')throw new TypeError('Invalid preparation owner');
    const check=value=>{
      if(!isCurrent()||value?.identity!==identity)throw new Error('Preparation owner changed');
      const c=value.status?.configuration;
      if(!c||typeof c.enabled!=='boolean'||typeof c.paused!=='boolean'||!Number.isSafeInteger(c.generation)||c.generation<0||!languages.has(c.language)||
        c.model!==null&&(typeof c.model!=='object'||Array.isArray(c.model)||!validText(c.model.model)||(c.model.route!==undefined&&!validText(c.model.route))||(c.model.thinking!==undefined&&!validText(c.model.thinking)))||c.enabled&&c.model===null)throw new TypeError('Invalid preparation configuration');
      return c;
    };
    if(!isCurrent())throw new Error('Preparation owner changed');
    const before=await api('/library/preparation'),configuration=check(before);
    if(configuration.language===language)return before;
    const candidate={enabled:configuration.enabled,model:configuration.model,paused:configuration.paused,generation:configuration.generation,language};
    const result=await api('/library/preparation',{method:'PUT',body:JSON.stringify(candidate)}),saved=check(result);
    if(saved.language!==language||saved.enabled!==candidate.enabled||saved.paused!==candidate.paused||saved.generation<=configuration.generation||
      JSON.stringify(saved.model)!==JSON.stringify(candidate.model))throw new Error('Preparation policy changed');
    return result;
  }
  const noActions=()=>({addDocument:false,addFolder:false,deleteFolder:false});
  // REQ-PAP-366 / REQ-PAP-116 (issue #1185): the server-held value decides;
  // only an exact earlier choice turns the card library off.
  function readPreference(value){return value==='false'?false:true;}
  function preferenceValue(value){if(typeof value!=='boolean')throw new TypeError('Invalid workspace preference');return String(value);}
  // REQ-PAP-366 / DET-PAP-360: one pure projection of the workspace entries.
  const activities=new Set(['idle','busy','completed','attention']);
  const needsYou=entry=>entry.activity==='attention'||entry.activity==='completed';
  function activityBadge(entry,labels={}){
    if(entry.activity==='busy')return {text:labels.working||'Working',variant:'live'};
    if(entry.activity==='completed')return {text:labels.completed||'Ready to review',variant:'success'};
    if(entry.activity==='attention')return {text:labels.attention||'Needs attention',variant:'caution'};
    if(entry.readOnly)return {text:labels.received||'Received',variant:'info'};
    return null;
  }
  // `captured` is the placement returned by an earlier call: positions and
  // sections stay put while the author looks; new entries append, closed go.
  function currentWork(entries,{grouped=true,captured=null,labels={}}={}){
    if(!Array.isArray(entries)||entries.some(entry=>!entry||!validText(entry.documentId)||typeof entry.title!=='string'||!activities.has(entry.activity)||typeof entry.readOnly!=='boolean'))throw new TypeError('Invalid workspace entries');
    if(captured!=null&&(!Array.isArray(captured.order)||captured.order.some(id=>typeof id!=='string')||!captured.sections||typeof captured.sections!=='object'||captured.grouped!==grouped))captured=null;
    const ids=entries.map(entry=>entry.documentId);
    if(new Set(ids).size!==ids.length)throw new TypeError('Duplicate workspace entry');
    const byId=new Map(entries.map(entry=>[entry.documentId,entry]));
    const sectionOf=entry=>!grouped?'all':needsYou(entry)?'needs':entry.activity==='busy'?'working':'open';
    const placement=new Map();
    if(captured)for(const id of captured.order)if(byId.has(id))placement.set(id,captured.sections[id]||sectionOf(byId.get(id)));
    for(const id of ids)if(!placement.has(id))placement.set(id,sectionOf(byId.get(id)));
    const order=[...placement.keys()];
    const definitions=grouped?[['needs',labels.needsYou||'Needs you'],['working',labels.workingSection||'Papyrus is working'],['open',labels.open||'Open']]:[['all',null]];
    const sections=definitions.map(([id,title])=>({id,title,documentIds:order.filter(doc=>placement.get(doc)===id)})).filter(item=>item.documentIds.length);
    const count=entries.length,attention=entries.filter(needsYou).length;
    const supporting=typeof labels.supporting==='function'?labels.supporting({count,needsYou:attention}):count+' open · '+attention+' need you';
    return {count,needsYou:attention,order,sections,supporting,empty:count===0,captured:{grouped,order,sections:Object.fromEntries(placement)}};
  }
  function project(payload,labels={}){
    if(!payload||!validText(payload.active_identity)||!['active','all'].includes(payload.scope)||typeof payload.include_archived!=='boolean'||!Array.isArray(payload.identities))throw new TypeError('Invalid library workspace response');
    const routes=new Map(),profiles=new Set(),unavailable=()=>({state:'unavailable',label:labels.summaryPending||'Summary pending',text:null});
    function library(profile){
      if(!validText(profile.fingerprint)||profiles.has(profile.fingerprint)||typeof profile.display_name!=='string'||profile.active!==(profile.fingerprint===payload.active_identity))throw new TypeError('Invalid library identity');
      profiles.add(profile.fingerprint);
      const own=profile.active,seen=new Set(),sceneId=(kind,id)=>profile.fingerprint+'/'+kind+'/'+id;
      function node(value,folderId,depth){
        if(!Array.isArray(value.documents)||!Array.isArray(value.folders)||!Number.isInteger(value.count)||!Number.isInteger(value.direct_count)||value.count<0||value.direct_count!==value.documents.length)throw new TypeError('Invalid library counts');
        const id=sceneId('folder',folderId||'root'),title=folderId?value.name:payload.scope==='all'?(profile.display_name.trim()||labels.unnamedIdentity||'Unnamed identity'):(labels.library||'Library');
        if(!validText(title)||depth>MAX_FOLDER_DEPTH||seen.has(id))throw new TypeError('Invalid library hierarchy');seen.add(id);
        const scope={id,title,kind:'folder',count:value.count,directCount:value.direct_count,summary:value.summary?folderSummary(value.summary,profile.fingerprint,folderId,labels):unavailable(),directSummary:value.direct_summary?folderSummary(value.direct_summary,profile.fingerprint,folderId,labels,'direct'):unavailable(),actionPolicy:own?{addDocument:true,addFolder:depth<MAX_FOLDER_DEPTH,deleteFolder:Boolean(folderId&&value.is_empty)}:noActions()};
        routes.set(id,{identityRef:profile.fingerprint,folderId:folderId||null,depth,active:own,title,kind:'folder'});
        const documents=value.documents.map(meta=>{
          if(!validText(meta.id)||typeof meta.title!=='string'||typeof meta.design!=='string'||typeof meta.archived!=='boolean'||typeof meta.immutable!=='boolean'||!payload.include_archived&&meta.archived)throw new TypeError('Invalid workspace document');
          const id=sceneId('document',meta.id);if(seen.has(id))throw new TypeError('Duplicate workspace document');seen.add(id);
          routes.set(id,{identityRef:profile.fingerprint,documentId:meta.id,folderId:folderId||null,active:own,kind:'document',meta:copy(meta)});
          return {id};
        });
        const children=value.folders.map(folder=>{if(!validText(folder.id)||typeof folder.is_empty!=='boolean')throw new TypeError('Invalid folder metadata');return node(folder,folder.id,depth+1);});
        if(scope.directCount+children.reduce((total,child)=>total+child.scope.count,0)!==scope.count)throw new TypeError('Workspace counts do not reconcile');
        return {scope,documents,children};
      }
      return node(profile,null,0);
    }
    const libraries=payload.identities.map(library);
    if(!profiles.has(payload.active_identity)||payload.scope==='active'&&libraries.length!==1)throw new TypeError('Workspace active identity is missing');
    const tree=payload.scope==='active'?libraries[0]:{scope:{id:'identities',title:labels.allIdentities||'All identities',kind:'folder',count:libraries.reduce((sum,row)=>sum+row.scope.count,0),directCount:0,summary:unavailable(),actionPolicy:noActions()},documents:[],children:libraries};
    return {tree,routes,identity:payload.active_identity,scope:payload.scope,includeArchived:payload.include_archived};
  }
  function layoutKey(projection){
    const key=node=>[node.scope.id,node.scope.title,node.scope.count,node.scope.directCount,node.documents.map(item=>item.id),node.children.map(key)];
    return JSON.stringify(key(projection.tree));
  }
  function restoredCamera(projection,camera){
    const overview={initial:{},reframe:null};
    if(!camera||!Number.isFinite(camera.zoom)||camera.zoom<1||!Number.isFinite(camera.panX)||!Number.isFinite(camera.panY)||typeof camera.focusId!=='string'||typeof camera.revealDocuments!=='boolean')return overview;
    function has(node){return node.scope.id===camera.focusId||node.scope.directCount>0&&node.scope.id+'/documents'===camera.focusId||node.children.some(has);}
    if(!has(projection.tree))return overview;
    const initial={zoom:camera.zoom,panX:camera.panX,panY:camera.panY,focusId:camera.focusId,revealDocuments:camera.revealDocuments};
    return camera.layoutKey===layoutKey(projection)?{initial,reframe:null}:{initial:{},reframe:{id:camera.focusId,revealDocuments:camera.revealDocuments}};
  }
  function matchingIds(projection,response){
    if(response.scope!==projection.scope||response.include_archived!==projection.includeArchived||!Array.isArray(response.results))throw new TypeError('Search scope changed');
    const ids=new Map([...projection.routes].filter(([,route])=>route.kind==='document').map(([id,route])=>[route.identityRef+'/'+route.documentId,id]));
    return [...new Set(response.results.map(hit=>{
      const id=ids.get(hit.identity_ref+'/'+hit.document_id);if(!id)throw new Error('Library membership changed. Retry search.');return id;
    }))];
  }
  // REQ-PAP-400 / DET-PAP-400 (issue #1574): the folders a received document
  // can be saved in: the active identity's Library itself, then every folder in
  // tree order, each a picker choice carrying its folder id (null for the root).
  function importFolderChoices(projection){
    if(!projection||!(projection.routes instanceof Map)||!projection.tree)throw new TypeError('Invalid library projection');
    const rootId=projection.identity+'/folder/root';
    const find=node=>{if(node.scope.id===rootId)return node;for(const child of node.children){const found=find(child);if(found)return found;}return null;};
    const root=find(projection.tree);
    if(!root)throw new TypeError('Library root missing');
    const choices=[];
    (function collect(node,parentId){
      const route=projection.routes.get(node.scope.id);
      choices.push({id:node.scope.id,parentId,name:node.scope.title,folderId:route?.folderId??null,eligible:true});
      for(const child of node.children)collect(child,node.scope.id);
    })(root,null);
    return choices;
  }
  // REQ-PAP-186, REQ-PAP-359 / UT-PAP-660: one pure eligibility projection
  // supplies both contextual-action admission and the destination chooser.
  function moveDestinations(projection,id){
    if(!projection||!(projection.routes instanceof Map)||!projection.tree)throw new TypeError('Invalid library move projection');
    const source=projection.routes.get(id);
    if(!source||!source.active||source.identityRef!==projection.identity||!['folder','document'].includes(source.kind)||source.kind==='folder'&&source.folderId===null)return [];
    const parents=new Map(),nodes=new Map();
    function walk(node,parent){nodes.set(node.scope.id,node);parents.set(node.scope.id,parent);for(const child of node.children)walk(child,node.scope.id);}
    walk(projection.tree,null);
    if(source.kind==='folder'&&!nodes.has(id))return [];
    const height=node=>node.children.length?1+Math.max(...node.children.map(height)):0;
    // Rust's str::trim uses Unicode White_Space, which intentionally excludes
    // the BOM that JavaScript trim removes. The store adds no normalization.
    const normalizedName=name=>name.replace(/^\p{White_Space}+|\p{White_Space}+$/gu,'').toLowerCase();
    const choices=[];
    for(const [key,to] of projection.routes){
      if(to.kind!=='folder'||!to.active||to.identityRef!==projection.identity||!nodes.has(key)||!Number.isInteger(to.depth)||to.depth<0||to.depth>MAX_FOLDER_DEPTH)continue;
      if(source.kind==='document'){
        if(to.folderId===source.folderId)continue;
      }else{
        let ancestor=key,descendant=false;
        while(ancestor){if(ancestor===id){descendant=true;break;}ancestor=parents.get(ancestor);}
        if(descendant||parents.get(id)===key||to.depth+1+height(nodes.get(id))>MAX_FOLDER_DEPTH)continue;
        const node=nodes.get(key);
        if(node.children.some(child =>child.scope.id!==id&&normalizedName(child.scope.title)===normalizedName(source.title)))continue;
      }
      choices.push([key,{identityRef:to.identityRef,folderId:to.folderId,depth:to.depth,active:to.active,title:to.title,kind:to.kind}]);
    }
    return choices;
  }
  function previewHTML(value,route){
    if(!value||value.document_id!==route.documentId||value.identity_ref!==route.identityRef||typeof value.html!=='string'||value.css!==null&&typeof value.css!=='string')throw new TypeError('Preview owner changed');
    if(value.css===null)return value.html;
    return '<!doctype html><html><head><meta charset="utf-8"><style>'+value.css.replace(/<\/style/gi,'<\\/style')+'</style></head><body data-papyrus-body>'+value.html+'</body></html>';
  }
  function cardMetadata(value,route,labels={}){
    if(!value||value.document_id!==route.documentId||value.identity_ref!==route.identityRef||'html' in value||'css' in value)throw new TypeError('Preview owner changed');
    const image=value.thumbnail;
    if(!image||!['current','pending','missing','failed'].includes(image.state))throw new TypeError('Invalid thumbnail state');
    if(image.state==='current'){
      if(!/^[a-f0-9]{64}$/.test(image.revision)||!/^[a-f0-9]{64}$/.test(image.render_key)||image.width!==424||image.height!==600||image.url!=='/api/documents/'+route.documentId+'/thumbnail/'+image.render_key||image.error!==null)throw new TypeError('Invalid current thumbnail');
    }else if(['revision','render_key','url','width','height'].some(key=>image[key]!==null)||image.error!==null&&typeof image.error!=='string')throw new TypeError('Invalid unavailable thumbnail');
    // Issue #1735: the card's own version state, never inferred from the list.
    const versionState=value.version_state;
    if(!versionState||!['initial','published','modified','invalid','received'].includes(versionState.kind)||versionState.version!=null&&!Number.isInteger(versionState.version))throw new TypeError('Invalid card version state');
    return {thumbnail:{...image},summary:summary(value.summary,labels),versionState:{kind:versionState.kind,version:versionState.version??null}};
  }
  function folderSummary(value,identity,folderId,labels={},kind=folderId?'folder':'root'){
    const language=expectedLanguage(labels);
    if(!['root','folder','direct'].includes(kind)||!value||value.identity!==identity||value.scope?.kind!==kind||value.scope?.folder_id!==(folderId||null)||!['empty','current','pending','stale','partial','unavailable','failed','ineligible'].includes(value.state))throw new TypeError('Invalid folder summary owner/state');
    const coverage=value.coverage;
    if(!coverage||['current','pending','failed'].some(key=>!Number.isInteger(coverage[key])||coverage[key]<0)||!Number.isInteger(value.direct_document_count)||value.direct_document_count<0||!Number.isInteger(value.recursive_document_count)||value.direct_document_count>value.recursive_document_count||coverage.current+coverage.pending+coverage.failed!==value.recursive_document_count)throw new TypeError('Invalid folder summary coverage');
    if(kind==='direct'&&value.direct_document_count!==value.recursive_document_count)throw new TypeError('Invalid direct summary coverage');
    if(['current','partial'].includes(value.state)&&typeof value.record?.summary!=='string')throw new TypeError('Missing folder summary text');
    const state=['current','partial'].includes(value.state)?labels.synchronized===false?'unavailable':value.record.schema!==2||value.record.prompt_version!==4||value.record.language!==language?'stale':value.state:value.state,label=labels[state]||({current:'Summary',partial:'Summary covers '+coverage.current+' of '+value.recursive_document_count+' active documents',pending:'Summary pending',stale:'Summary out of date',empty:'No active documents',unavailable:'Summary pending',failed:'Summary failed',ineligible:'Summary pending'})[state];
    return {state,label,text:['current','partial'].includes(state)?value.record.summary:state==='empty'?(labels.emptyText||'No active documents in this folder.'):null};
  }
  function summary(value,labels={}){
    const language=expectedLanguage(labels);
    let state=value?.state;
    if(!['current','pending','stale','unavailable','ineligible'].includes(state))throw new TypeError('Invalid cached summary');
    if(state==='current'&&typeof value.record?.summary!=='string')throw new TypeError('Invalid cached summary text');
    if(state==='current'){
      if(labels.synchronized===false)state='unavailable';
      else if(value.record.schema!==2||value.record.prompt_version!==4||value.record.language!==language)state='stale';
    }
    return {state,label:labels[state]||({current:'Summary',pending:'Summary pending',stale:'Summary out of date',unavailable:'Summary pending',ineligible:'Summary pending'})[state],text:state==='current'?value.record.summary:null};
  }
  // Issue #1443 / REQ-PAP-356 / DET-PAP-349: the request a settled Library
  // Open hands to the opened document's conversation, or null. Pure.
  function libraryHandoff(destination,owns){
    if(!owns||!destination||destination.kind!=='document'||destination.identity_ref!==owns.identity)return null;
    if(!owns.current)return null;
    const request=destination.handoff?.request;
    return validText(request)?request.trim():null;
  }
  return Object.freeze({MAX_FOLDER_DEPTH,libraryHandoff,project,layoutKey,restoredCamera,matchingIds,moveDestinations,importFolderChoices,previewHTML,cardMetadata,summary,folderSummary,synchronizeLanguage,readPreference,preferenceValue,preferenceKey,currentWork,activityBadge});
});
