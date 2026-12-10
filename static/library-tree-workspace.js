// GENERATED from design-system/library-tree-workspace.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
// REQ-PAP-359 / DET-PAP-352: canonical folder navigation and direct preview plane.
(function (root) {
  'use strict';
  function create(options = {}) {
    const S = root.PapyrusSignal, document = options.document || root.document;
    const view = document.defaultView || root;
    const n = (tag, data) => S.node(tag, {document, ...data});
    const labels = options.labels || {}, nodes = new Map(), parents = new Map(), depths = new Map(), documentOwners = new Map();
    if (typeof options.createPreview !== 'function') throw new TypeError('Library tree requires a preview factory');
    // REQ-PAP-359 / DET-PAP-352 (issue #1729): while the caller creates an
    // item, the selected folder's actions are shown disabled.
    if (options.actionsDisabled != null && typeof options.actionsDisabled !== 'boolean') throw new TypeError('Invalid library action state');
    let actionsDisabled = options.actionsDisabled === true, folderControls = [], folderGroup = null;
    // REQ-PAP-359 / DET-PAP-352 (issue #1750): with siblingRoots the given tree
    // is a container whose children are drawn as top-level roots, in order.
    if (options.siblingRoots != null && typeof options.siblingRoots !== 'boolean') throw new TypeError('Invalid library sibling roots');
    const siblingRoots = options.siblingRoots === true;
    const states=['current','pending','stale','partial','empty','unavailable','failed','disabled','not_configured','ineligible'];
    const validSummary=value=>value && states.includes(value.state) && typeof value.label==='string' && (value.text==null || typeof value.text==='string');
    const subtreeRefs=new Map();
    function index(input, parent, depth) {
      const node=input && {scope:input.scope && detachedScope(input.scope),documents:input.documents && input.documents.map(value=>({...value})),children:input.children};
      if (!node || !node.scope || typeof node.scope.id !== 'string' || !node.scope.id.trim() || typeof node.scope.title!=='string' || !node.scope.title.trim() || nodes.has(node.scope.id)
          || !Array.isArray(node.documents) || !Array.isArray(node.children)
          || depth > (options.tree?.scope?.id==='identities'||siblingRoots?6:5) || node.scope.summary!=null && !validSummary(node.scope.summary)
          || node.scope.actionPolicy!=null && ['addDocument','addFolder','deleteFolder'].some(key=>typeof node.scope.actionPolicy[key]!=='boolean')
          || !Number.isSafeInteger(node.scope.count) || node.scope.count < 0 || node.scope.directCount !== node.documents.length) {
        throw new TypeError('Invalid library tree');
      }
      nodes.set(node.scope.id, node); parents.set(node.scope.id, parent); depths.set(node.scope.id, depth);
      // DET-PAP-422 (issue #1697): an entry's optional `ref` names the document
      // it shows; a folder counts every document once, however many folders
      // below it show that document. Without refs this is the plain sum.
      const refs=new Set();
      for (const value of node.documents) {
        if (!value || typeof value.id !== 'string' || !value.id.trim() || documentOwners.has(value.id)
            || value.ref!=null && (typeof value.ref!=='string' || !value.ref.trim())) throw new TypeError('Invalid library document');
        documentOwners.set(value.id, node.scope.id);
        refs.add(value.ref ?? value.id);
      }
      node.children=node.children.map(child=>index(child,node.scope.id,depth+1));
      for (const child of node.children) for (const ref of subtreeRefs.get(child.scope.id)) refs.add(ref);
      subtreeRefs.set(node.scope.id, refs);
      if (node.scope.count !== refs.size) throw new TypeError('Library counts do not reconcile');
      return node;
    }
    const dataTree=index(options.tree, null, 0);
    // DET-PAP-360 (issue #1185): My current work is a navigation entry above
    // the library root whose cards come from the caller's workspace entries.
    const currentWorkId='current-work';
    function validCurrentWork(value) {
      if (value==null) return null;
      const element=item=>item==null||item.nodeType===1;
      if (typeof value!=='object'||typeof value.title!=='string'||!value.title.trim()||!Number.isSafeInteger(value.count)||value.count<0||!Number.isSafeInteger(value.needsYou)||value.needsYou<0||value.needsYou>value.count
          ||value.supporting!=null&&typeof value.supporting!=='string'||value.countLabel!=null&&typeof value.countLabel!=='string'||!element(value.controls)||typeof value.createPreview!=='function'
          ||!Array.isArray(value.sections)||value.sections.some(section=>!section||typeof section.id!=='string'||section.title!=null&&typeof section.title!=='string'||!Array.isArray(section.ids)||section.ids.some(id=>typeof id!=='string'||!id))
          ||value.sections.reduce((total,section)=>total+section.ids.length,0)!==value.count||new Set(value.sections.flatMap(section=>section.ids)).size!==value.count
          ||!value.empty||typeof value.empty.title!=='string'||value.empty.supporting!=null&&typeof value.empty.supporting!=='string') throw new TypeError('Invalid current work');
      return {...value,sections:value.sections.map(section=>({...section,ids:[...section.ids]})),empty:{...value.empty}};
    }
    let currentWork=validCurrentWork(options.currentWork);
    const initial = options.initial || {};
    const containerId = siblingRoots ? dataTree.scope.id : 'identities';
    const libraryRoot = dataTree.scope.id === 'identities' || siblingRoots
      ? (options.activeRootId==null?dataTree.children[0]:dataTree.children.find(child => child.scope.id === options.activeRootId)) : dataTree;
    const isRoot = node => siblingRoots ? parents.get(node.scope.id) === containerId : node === libraryRoot;
    if (!libraryRoot) throw new TypeError('Library tree requires an active root');
    let focusId = currentWork && initial.focusId===currentWorkId ? currentWorkId : nodes.has(initial.focusId) && initial.focusId !== containerId && (siblingRoots || rootFor(initial.focusId)===libraryRoot) ? initial.focusId : libraryRoot.scope.id;
    let expanded = new Set((initial.expandedFolderIds || [libraryRoot.scope.id]).filter(id => nodes.has(id)));
    if (initial.treeWidth != null && (!Number.isFinite(initial.treeWidth) || initial.treeWidth <= 0)) throw new TypeError('Invalid tree width');
    let query = '', matches = [], curatedView = null, destroyed = false, treeWidth = initial.treeWidth || 264, preferredTreeWidth = treeWidth, resizing = null;
    // REQ-PAP-359 / DET-PAP-352: resolve capabilities before adopting retained
    // controls. A factory sees detached selected metadata, never the live scope.
    const actionSource = options.folderActions ?? {};
    const actionKeys = ['onAddDocument','onAddFolder','onRename','onMove','onMoveToIdentity','onDelete'];
    const callbackObject = value => value != null && typeof value === 'object' && !Array.isArray(value) && typeof value.then !== 'function';
    if (typeof actionSource !== 'function' && !callbackObject(actionSource)) throw new TypeError('Invalid library folder actions');
    function detachedScope(scope) {
      return {...scope, ...(scope.summary != null ? {summary:{...scope.summary}} : {}), ...(scope.directSummary != null ? {directSummary:{...scope.directSummary}} : {}), ...(scope.actionPolicy != null ? {actionPolicy:{...scope.actionPolicy}} : {})};
    }
    function resolveActions(node) {
      const value = typeof actionSource === 'function' ? actionSource(detachedScope(node.scope)) : actionSource;
      if (!callbackObject(value)) throw new TypeError('Library folder action factory requires a synchronous callback object');
      const actions = {};
      for (const key of actionKeys) {
        const callback = value[key];
        if (callback != null && typeof callback !== 'function') throw new TypeError('Invalid library folder action callback: ' + key);
        actions[key] = callback;
      }
      return actions;
    }
    const workSelected=()=>Boolean(currentWork)&&focusId===currentWorkId;
    const initialActions = workSelected() ? null : resolveActions(nodes.get(focusId));
    const previews = new Set(), removers = [];
    const tree = n('div', {className:'library-tree-workspace__tree'});
    const workNav = n('div', {className:'library-tree-workspace__current-work'});
    const navigation = n('nav', {className:'library-tree-workspace__navigation', attributes:{'aria-label':labels.folders || 'Folders'}, content:[workNav, options.archiveControl, tree].filter(Boolean)});
    const header = n('div', {className:'library-tree-workspace__heading'});
    const grid = n('div', {className:'library-tree-workspace__cards'});
    const scroll = n('div', {className:'library-tree-workspace__scroll', content:grid});
    const pane = S.card({document, framed:false, className:'library-tree-workspace__content', content:n('div',{className:'library-tree-workspace__body',content:[header,scroll]})});
    const searchArchive = n('div',{className:'library-tree-workspace__search-archive'});
    const handle = S.paneSeparator({document, label:labels.resize || 'Resize folder tree', side:'end', valueMin:180, valueNow:treeWidth, attributes:{'data-tree-resize':'true'}});
    const element = n('div',{className:'library-tree-workspace', content:[navigation,handle,pane], attributes:{'data-search-active':'false','data-chat-view-active':'false'}});
    let folderOverlay = null, folderTitle = null, folderSummary = null;
    // REQ-PAP-359 / DET-PAP-352 (issue #1755): New folder shows a provisional
    // folder with its name field open; nothing exists until a name is confirmed.
    let draft = null;
    function removeDraft() {
      if(!draft)return null;
      const parentId=draft.parentId,parent=nodes.get(parentId);
      parent.children=parent.children.filter(child=>child!==draft.node);
      nodes.delete(draft.id);parents.delete(draft.id);depths.delete(draft.id);
      if(!draft.wasExpanded)expanded.delete(parentId);
      if(focusId===draft.id)focusId=parentId;
      // An open name field is closed with the folder it was naming.
      const editor=draft.editor;draft=null;editor?.cancelEdit();return parentId;
    }
    function cancelDraft(focus) {
      const parentId=removeDraft();if(parentId==null||destroyed)return false;
      renderTree();renderContent();
      if(focus)tree.querySelector('[data-folder-select="'+parentId+'"]')?.focus({preventScroll:true});
      return true;
    }
    function renderHeading(node, actions) {
      const editable=!isRoot(node) && node.scope.actionPolicy?.addDocument && typeof actions.onRename==='function';
      folderTitle=editable?S.editableLabel({document,text:visibleTitle(node),tagName:'h2',typography:'lead',kind:'folder',commitLabels:labels.renameCommit,
        tooltip:labels.renameHint||'Edit name',onEdited:name=>{if(!destroyed&&!query&&focusId===node.scope.id)return actions.onRename(detachedScope(node.scope),name);}}):null;
      folderSummary=n('div',{content:summaryText(node.scope.summary)});
      header.replaceChildren(S.card({document,framed:false,...(folderTitle?{titleNode:folderTitle}:{title:visibleTitle(node)}),supporting:folderSummary}));
    }
    const visibleTitle=node=>node===libraryRoot&&!siblingRoots?(labels.library||node.scope.title):node.scope.title;
    const summaryPlain=summary=>summary?.text?S.summaryText({document,text:summary.text,presentation:'plain'}).textContent:'';
    // REQ-PAP-359 / DET-PAP-352 (issue #1611): a folder's number is its filtered
    // recursive document count; folders are never added to it.
    const documentCountLabel = count => typeof labels.folderDocuments === 'function'
      ? labels.folderDocuments(count) : count + (count === 1 ? ' document' : ' documents');
    function pathFor(id) {
      const folderId = documentOwners.get(id) || id, path = [];
      let current = nodes.get(folderId);
      while (current && current.scope.id !== containerId) {path.unshift(current.scope.title);current=nodes.get(parents.get(current.scope.id));}
      return path.join(' / ');
    }
    function rootFor(id) {
      let current = documentOwners.get(id) || id;
      while (parents.get(current) && parents.get(current) !== containerId) current = parents.get(current);
      return nodes.get(current);
    }
    function clearPreviews() {for (const preview of previews) preview.controller?.destroy(); previews.clear();}
    function preview(id, searching) {
      const value = options.createPreview({id, path:searching ? pathFor(id) : null});
      if (!value || value.nodeType !== 1 || value.parentNode) throw new TypeError('Library preview factory requires an unowned Element');
      previews.add(value);value.setAttribute("data-library-document",id);return value;
    }
    function workPreview(id) {
      const value=currentWork.createPreview(id);
      if (!value || value.nodeType !== 1 || value.parentNode) throw new TypeError('Current work preview factory requires an unowned Element');
      previews.add(value);value.setAttribute('data-current-work-document',id);return value;
    }
    function summaryText(summary) {
      // REQ-PAP-359 / UT-PAP-659: the folder name owns the heading; the AI
      // supplies only its supporting body, without changing the cached text.
      return n('div',{content:[...(summary?.state==='current'?[]:[S.badge({document,text:summary?.label || labels.summaryPending || 'Summary pending',variant:['failed','unavailable'].includes(summary?.state)?'error':'outline'})]),...(summary?.text?[S.summaryText({document,text:summary.text,presentation:'supporting'})]:[])]});
    }
    function choose(id, event) {
      if (destroyed || !nodes.has(id) || id === containerId) return false;
      if(element.querySelector('.inline-name-edit')){element.querySelector('.inline-name-edit__field')?.focus({preventScroll:true});return false;}
      let ancestor=id;while(parents.get(ancestor)&&parents.get(ancestor)!==containerId)ancestor=parents.get(ancestor);if(!siblingRoots&&ancestor!==libraryRoot.scope.id)return false;
      curatedView=null;
      const folder=nodes.get(id);
      const actions=query?null:resolveActions(folder);
      // DET-PAP-360: arriving from My current work selects an open folder without folding it.
      if(folder.children.length&&!(focusId===currentWorkId&&expanded.has(id))){if(expanded.has(id))expanded.delete(id);else expanded.add(id);}
      focusId=id;renderTree();renderContent(actions);
      if(event?.detail===0)tree.querySelector('[data-folder-select="'+id+'"]')?.focus({preventScroll:true});
      options.onChange?.(snapshot());return true;
    }
    function chooseCurrentWork(event) {
      if (destroyed || !currentWork || query) return false;
      if(element.querySelector('.inline-name-edit')){element.querySelector('.inline-name-edit__field')?.focus({preventScroll:true});return false;}
      curatedView=null;
      focusId=currentWorkId;renderTree();renderContent(null);
      if(event?.detail===0)workNav.querySelector('[data-current-work-select]')?.focus({preventScroll:true});
      options.onChange?.(snapshot());return true;
    }
    function renderCurrentWork() {
      workNav.hidden=!currentWork;
      if(!currentWork){workNav.replaceChildren();return;}
      const selected=focusId===currentWorkId;
      const count=S.badge({document,text:String(currentWork.count),variant:currentWork.needsYou>0?'caution':'outline',attributes:{'data-current-work-count':'true','aria-label':currentWork.countLabel||String(currentWork.count)}});
      const tile=S.listTile({document,title:currentWork.title,interactive:true,active:selected,onClick:event=>chooseCurrentWork(event),
        attributes:{'data-current-work-select':'true','aria-current':selected?'page':null}});
      workNav.replaceChildren(S.list({document,embedded:true,tree:true,navigation:true,guides:false,separators:false,attributes:{'aria-label':currentWork.title},
        items:[S.listItem({document,id:currentWorkId,depth:1,leading:S.materialIcon({document,symbol:'description'}),tile,trailing:n('div',{className:'library-tree-workspace__metadata',content:count}),attributes:{'data-current-work-row':'true'}})]}));
    }
    function renderTree() {
      if(destroyed)return;
      renderCurrentWork();
      const top=navigation.scrollTop,rows=[];
      function walk(node) {
        const id=node.scope.id,open=expanded.has(id),hasChildren=node.children.length>0;
        const metadata=S.badge({document,text:String(node.scope.count),variant:'outline',attributes:{'data-folder-entry-count':id,'aria-label':documentCountLabel(node.scope.count)}});
        const tile=S.listTile({document,title:visibleTitle(node),interactive:true,active:id===focusId,onClick:event=>choose(id,event),
          infoTooltip:node===draft?.node?null:[node.scope.summary?.state==='current'?'':node.scope.summary?.label,summaryPlain(node.scope.summary)].filter(Boolean).join(' · ') || labels.summaryPending || 'Summary pending',
          attributes:{'data-folder-select':id,'aria-current':id===focusId?'page':null,'aria-expanded':hasChildren?String(open):null}});
        const toggle=hasChildren?S.iconButton({document,symbol:'chevron_right',variant:'quiet',
          label:open?(labels.collapse||'Collapse folder'):(labels.expand||'Expand folder'),title:open?(labels.collapse||'Collapse folder'):(labels.expand||'Expand folder'),
          attributes:{'data-folder-disclosure':id,'aria-expanded':String(open)},onClick:event=>{
            if(destroyed||query)return;
            if(open)expanded.delete(id);else expanded.add(id);renderTree();
            if(event.detail===0)tree.querySelector('[data-folder-disclosure="'+id+'"]')?.focus({preventScroll:true});
            options.onChange?.(snapshot());
          }}):null;
        const trailing=n('div',{className:'library-tree-workspace__metadata',content:[metadata,toggle].filter(Boolean)});
        rows.push(S.listItem({document,id,depth:siblingRoots?depths.get(id)-depths.get(containerId):depths.get(id)-depths.get(libraryRoot.scope.id)+1,leading:S.folderMark({document,count:node.documents.length,populated:node.scope.count>0||node.children.length>0}),tile,trailing,
          expanded:hasChildren?open:undefined,attributes:{'data-folder-row':id}}));
        if(open)for(const child of node.children)walk(child);
      }
      if(siblingRoots)for(const rootNode of dataTree.children)walk(rootNode);else walk(libraryRoot);
      tree.replaceChildren(S.list({document,embedded:true,tree:true,navigation:true,guides:false,separators:false,items:rows,attributes:{'aria-label':labels.folders||'Folders'}}));
      navigation.scrollTop=top;
    }
    function folderActions(node, actions) {
      const policy=node.scope.actionPolicy || {}, id=node.scope.id, controls=[];
      const add=(callback,symbol,label)=>{if(typeof callback==='function')controls.push(S.iconButton({document,symbol,variant:'quiet',label,title:label,disabled:actionsDisabled,onClick:()=>{if(!destroyed&&!query&&!actionsDisabled&&focusId===id)callback(detachedScope(node.scope));}}));};
      if(policy.addDocument)add(actions.onAddDocument,'note_add',labels.addDocument||'New document');
      if(policy.addFolder)add(actions.onAddFolder,'create_new_folder',labels.addFolder||'New folder');
      if(!isRoot(node) && policy.addDocument){if(typeof actions.onRename==='function')add(()=>S.editableLabel.start(folderTitle),'edit',labels.rename||'Rename');add(actions.onMove,'drive_file_move',labels.move||'Move');add(actions.onMoveToIdentity,'switch_account',labels.moveToIdentity||'Move to another identity…');}
      if(policy.deleteFolder)add(actions.onDelete,'delete',labels.delete||'Delete');
      folderControls=controls;folderGroup=S.actionGroup({document,layout:'context',actions:controls});
      // Issue #1734: a busy group keeps its strip, the buttons greyed out.
      if(actionsDisabled)folderGroup.setAttribute('aria-busy','true');
      return folderGroup;
    }
    function renderContent(resolvedActions) {
      if(destroyed)return;
      const chatActive=!query&&Boolean(curatedView);
      const actions=query||workSelected()||chatActive||draft&&focusId===draft.id?null:(resolvedActions || resolveActions(nodes.get(focusId)));
      const top=scroll.scrollTop;clearPreviews();folderOverlay?.controller.destroy();folderOverlay?.remove();folderOverlay=null;folderControls=[];folderGroup=null;
      navigation.hidden=Boolean(query);handle.hidden=Boolean(query);element.dataset.searchActive=String(Boolean(query));element.dataset.chatViewActive=String(chatActive);
      if(options.archiveControl){if(query){if(options.archiveControl.parentNode!==searchArchive)searchArchive.prepend(options.archiveControl);}else if(options.archiveControl.parentNode!==navigation)navigation.insertBefore(options.archiveControl,tree);}
      header.replaceChildren();grid.replaceChildren();grid.dataset.searchResults=String(Boolean(query));grid.dataset.currentWork=String(!query&&!chatActive&&workSelected());grid.dataset.chatResults=String(chatActive);
      if(query) {
        header.append(searchArchive);
        const groups=new Map();
        for(const id of matches){const owner=rootFor(id);if(!owner)continue;if(!groups.has(owner.scope.id))groups.set(owner.scope.id,{owner,ids:[]});groups.get(owner.scope.id).ids.push(id);}
        for(const {owner,ids} of groups.values())grid.append(S.card({document,framed:false,surface:'panel',title:owner.scope.title,
          content:n('div',{className:'library-tree-workspace__identity-cards',content:ids.map(id=>preview(id,true))}),
          attributes:{'data-search-identity':owner.scope.id.split('/folder/')[0]}}));
      } else if(curatedView) {
        pane.dataset.scopeId='chat-selection';delete pane.dataset.selectedFolder;delete pane.dataset.newFolder;
        const clear=S.button({document,text:labels.clearChatSelection||'Clear',variant:'quiet',leadingSymbol:'close',
          onClick:()=>{if(destroyed||!curatedView)return;const onClear=curatedView.onClear;curatedView=null;renderContent();options.onChange?.(snapshot());onClear?.();},
          attributes:{'data-library-chat-clear':'true'}});
        header.replaceChildren(S.card({document,framed:false,title:curatedView.heading,supporting:documentCountLabel(curatedView.ids.length),actions:clear,attributes:{'data-library-chat-view':'true'}}));
        grid.append(...curatedView.ids.map(id=>preview(id,true)));
        if(!curatedView.ids.length)grid.append(S.listEmpty({document,title:labels.empty||'No documents yet'}));
      } else if(workSelected()) {
        pane.dataset.scopeId=currentWorkId;delete pane.dataset.selectedFolder;
        header.replaceChildren(S.card({document,framed:false,title:currentWork.title,supporting:currentWork.supporting||'',...(currentWork.controls?{actions:currentWork.controls}:{})}));
        for(const section of currentWork.sections){
          if(!section.ids.length)continue;
          const cards=n('div',{className:'library-tree-workspace__identity-cards',content:section.ids.map(id=>workPreview(id))});
          grid.append(S.card({document,framed:false,...(section.title?{title:section.title}:{}),content:cards,attributes:{'data-current-work-section':section.id}}));
        }
        if(!currentWork.count)grid.append(S.listEmpty({document,title:currentWork.empty.title,supporting:currentWork.empty.supporting||''}));
      } else if(draft&&focusId===draft.id) {
        // Issue #1755: a folder that is being named does not exist yet. Its
        // heading is the open name field; it has no documents and no actions.
        pane.dataset.scopeId=draft.parentId;pane.dataset.selectedFolder=draft.parentId;pane.dataset.newFolder='true';
        folderSummary=null;
        folderTitle=S.editableLabel({document,text:draft.node.scope.title,tagName:'h2',typography:'lead',kind:'folder',commitLabels:labels.createCommit||labels.renameCommit,tooltip:labels.renameHint||'Edit name',commitUnchanged:true,
          onEdited:name=>draft.onCreate(name),onFinish:reason=>cancelDraft(reason!=='saved')});
        header.replaceChildren(S.card({document,framed:false,titleNode:folderTitle}));
        grid.append(S.listEmpty({document,title:labels.empty||'No documents yet'}));
      } else {
        const node=nodes.get(focusId);pane.dataset.scopeId=focusId;pane.dataset.selectedFolder=focusId;delete pane.dataset.newFolder;
        renderHeading(node, actions);
        grid.append(...node.documents.map(value=>preview(value.id,false)));
        if(!node.documents.length)grid.append(S.listEmpty({document,title:labels.empty||'No documents yet'}));
        const group=folderActions(node, actions);
        folderOverlay=S.previewOverlay({document,owner:pane,actions:group,actionPlacement:'center'});
        pane.append(folderOverlay);
      }
      scroll.scrollTop=top;resize();
    }
    function snapshot() {
      return {focusId:draft&&focusId===draft.id?draft.parentId:focusId,expandedFolderIds:[...expanded],treeWidth:preferredTreeWidth,query,matches:[...matches],
        ...(curatedView?{curatedView:{heading:curatedView.heading,ids:[...curatedView.ids]}} :{}),
        scopes:[...nodes.values()].filter(node=>node!==draft?.node).map(node=>({id:node.scope.id,title:node.scope.title,count:node.scope.count,directCount:node.scope.directCount,summary:node.scope.summary?{...node.scope.summary}:null})),
        documents:[...documentOwners].map(([id,ownerId])=>({id,ownerId,visible:query?matches.includes(id):curatedView?curatedView.ids.includes(id):ownerId===focusId}))};
    }
    function resize() {
      if(destroyed)return;
      const max=Math.max(180,Math.min(500,element.getBoundingClientRect().width-220));
      treeWidth=Math.max(180,Math.min(max,preferredTreeWidth));
      element.style.setProperty('--library-tree-inline',treeWidth+'px');
      S.paneSeparator.configure(handle,{valueMin:180,valueMax:max,valueNow:treeWidth,active:Boolean(resizing)});
    }
    function listen(target,type,callback) {target.addEventListener(type,callback);removers.push(()=>target.removeEventListener(type,callback));}
    listen(handle,'pointerdown',event=>{if(event.button!==0||query)return;event.preventDefault();handle.blur();resizing={id:event.pointerId,x:event.clientX,width:treeWidth};handle.setPointerCapture(event.pointerId);resize();});
    listen(handle,'pointermove',event=>{if(resizing?.id!==event.pointerId)return;preferredTreeWidth=Math.max(180,Math.min(500,resizing.width+event.clientX-resizing.x));resize();});
    const finish=event=>{if(resizing && (event.pointerId==null||resizing.id===event.pointerId)){resizing=null;resize();options.onChange?.(snapshot());}};
    for(const type of ['pointerup','pointercancel','lostpointercapture'])listen(handle,type,finish);
    listen(handle,'keydown',event=>{
      let value=treeWidth,step=event.shiftKey?64:16;
      if(event.key==='ArrowRight')value+=step;else if(event.key==='ArrowLeft')value-=step;
      else if(event.key==='Home')value=180;else if(event.key==='End')value=500;else return;
      event.preventDefault();preferredTreeWidth=Math.max(180,Math.min(500,value));resize();options.onChange?.(snapshot());
    });
    listen(view,'resize',resize);listen(view,'blur',finish);
    const observer=view.ResizeObserver?new view.ResizeObserver(resize):null;observer?.observe(element);
    element.controller={
      // Issue #1487: a folder selected by id (a new folder, five levels down)
      // opens every ancestor, so its row is visible in the tree.
      snapshot,pathFor,selectFolder(id){if(!destroyed&&nodes.has(id)){let ancestor=parents.get(id);while(ancestor){expanded.add(ancestor);ancestor=parents.get(ancestor);}}return choose(id);},
      selectCurrentWork(){return chooseCurrentWork();},
      setCurrentWork(value) {
        if(destroyed)return false;
        const next=validCurrentWork(value);
        if(!next&&focusId===currentWorkId)focusId=libraryRoot.scope.id;
        currentWork=next;renderCurrentWork();
        if(!query&&(workSelected()||!next&&pane.dataset.scopeId===currentWorkId))renderContent(workSelected()?null:undefined);
        return true;
      },
      renameSelectedFolder(){if(destroyed||query||!folderTitle)return null;return S.editableLabel.start(folderTitle);},
      // Issue #1755: show a provisional folder under `parentId` with its name
      // field open. `onCreate(name)` creates the folder; while it is pending
      // the field is busy, and its rejection is shown in the field, which
      // stays open. Cancelling removes the provisional folder.
      nameNewFolder(parentId,settings={}) {
        if(destroyed||query||draft||actionsDisabled||!nodes.has(parentId)||parentId===containerId||element.querySelector('.inline-name-edit'))return null;
        if(typeof settings.title!=='string'||!settings.title.trim()||typeof settings.onCreate!=='function')throw new TypeError('Invalid new folder');
        curatedView=null;
        const parent=nodes.get(parentId),id=parentId+'/new-folder';
        if(nodes.has(id))return null;
        const node={scope:{id,title:settings.title,count:0,directCount:0},documents:[],children:[]};
        draft={id,parentId,node,onCreate:settings.onCreate,wasExpanded:expanded.has(parentId)};
        parent.children=[...parent.children,node];nodes.set(id,node);parents.set(id,parentId);depths.set(id,depths.get(parentId)+1);
        let ancestor=parentId;while(ancestor){expanded.add(ancestor);ancestor=parents.get(ancestor);}
        focusId=id;renderTree();renderContent();
        tree.querySelector('[data-folder-row="'+id+'"]')?.scrollIntoView?.({block:'nearest'});
        const editor=S.editableLabel.start(folderTitle);
        if(!editor){cancelDraft(false);return null;}
        draft.editor=editor;return editor;
      },
      // Issue #1729: the state outlives selection, search and summary re-renders.
      setActionsDisabled(value) {
        if(destroyed)return false;
        if(typeof value!=='boolean')throw new TypeError('Invalid library action state');
        actionsDisabled=value;for(const control of folderControls)control.disabled=value;
        if(folderGroup){if(value)folderGroup.setAttribute('aria-busy','true');else folderGroup.removeAttribute('aria-busy');}
        // The canonical overlay decides on a resize whether it shows its strip
        // (a busy group keeps it, issue #1734), so ask it again now.
        if(folderOverlay){const box=pane.getBoundingClientRect();folderOverlay.controller.fit({width:box.width,height:box.height});}
        return true;
      },
      setCuratedView(value) {
        if(destroyed)return false;
        if(value==null){if(!curatedView)return true;curatedView=null;renderContent();options.onChange?.(snapshot());return true;}
        if(typeof value!=='object'||typeof value.heading!=='string'||!value.heading.trim()||!Array.isArray(value.ids)||value.ids.some(id=>!documentOwners.has(id))||(value.onClear!=null&&typeof value.onClear!=='function'))throw new TypeError('Invalid library curated view');
        if(removeDraft()!=null)renderTree();
        query='';matches=[];curatedView={heading:value.heading.trim(),ids:[...new Set(value.ids)],onClear:value.onClear||null};
        renderContent();options.onChange?.(snapshot());return true;
      },
      setMatches(ids,settings={}) {
        if(destroyed)return false;
        if(!Array.isArray(ids)||ids.some(id=>!documentOwners.has(id))||settings.query!=null && typeof settings.query!=='string')throw new TypeError('Invalid library search matches');
        if(removeDraft()!=null)renderTree();
        const nextQuery=(settings.query||'').trim();
        if(nextQuery)curatedView=null;
        const actions=nextQuery||workSelected()||curatedView?null:resolveActions(nodes.get(focusId));
        query=nextQuery;matches=[...new Set(ids)];renderContent(actions);return true;
      },
      setSummary(id,summary) {
        if(destroyed)return false;
        const node=nodes.get(id);if(!node)return false;
        if(!validSummary(summary))throw new TypeError('Invalid library summary');
        if(node.scope.summary?.state===summary.state&&node.scope.summary?.label===summary.label&&node.scope.summary?.text===summary.text)return true;
        node.scope.summary={...summary};renderTree();
        if(!query && !curatedView && id===focusId && !workSelected())folderSummary?.replaceChildren(summaryText(summary));
        return true;
      },
      revealDocument(id,settings={}) {
        if(destroyed)return false;
        const owner=documentOwners.get(id);if(!owner)return false;
        removeDraft();
        const actions=resolveActions(nodes.get(owner));
        curatedView=null;query='';matches=[];focusId=owner;let ancestor=owner;while(ancestor){expanded.add(ancestor);ancestor=parents.get(ancestor);}
        renderTree();renderContent(actions);const value=[...previews].find(node=>node.dataset.libraryDocument===id);
        value?.scrollIntoView({block:'nearest'});value?.controller?.captionTitle?.focus({preventScroll:true});
        if(value?.controller?.cardFrame)S.contextLane.markArrival(value.controller.cardFrame);
        if(settings.editName && value?.controller?.captionTitle)S.editableLabel.start(value.controller.captionTitle);
        options.onChange?.(snapshot());return true;
      },
      destroy(){if(destroyed)return;destroyed=true;clearPreviews();folderOverlay?.controller.destroy();folderOverlay?.remove();observer?.disconnect();for(const remove of removers)remove();}
    };
    renderTree();renderContent(initialActions);return element;
  }
  root.PapyrusLibraryTreeWorkspace={create};
})(typeof window==='undefined'?globalThis:window);
