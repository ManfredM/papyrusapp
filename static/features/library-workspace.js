  // REQ-PAP-359 / DET-PAP-352: one optional adapter over canonical Signal.
  var libraryWorkspaceVisible = false;
  var libraryWorkspaceTools = null;
  var libraryConversationView = null;
  // REQ-PAP-366 / DET-PAP-360: My current work entry state.
  let libraryEnterCurrentWork=false,currentWorkCaptured=null,currentWorkSignature='',libraryFocus=null,libraryEntryTurnDocument=null;
  let libraryOpening = false, libraryEntryGeneration = 0, pendingLibraryFolderId = null;
  let libraryConversationReadOnly = false;
  let libraryConversationSaved = null, libraryDraftTimer = null, libraryDraftWrites = Promise.resolve();
  // REQ-PAP-356 / DET-PAP-349: local edits and admitted sends outlive DTO
  // replacement, so a late canceled turn cannot restore over newer intent.
  let libraryDraftRevision = 0, librarySubmissionGeneration = 0;
  // REQ-PAP-366: the browser copy is only a cache until server preferences load.
  let librarySpace = null, libraryInsight = null, libraryProjection = null;
  let librarySpaceRequest = 0, librarySpaceSearch = 0, librarySpaceSearchTimer = null;
  let librarySpaceQuery = '', librarySpaceAll = rememberedSearchScope(), librarySpaceArchived = false;
  let librarySpaceFeedback = null, librarySpaceSelection = null, librarySpaceStage = null, librarySummaryTimer = null, libraryTreeArchiveControl = null;
  let librarySelectedIds = new Set(), librarySelectedIdentity = null;
  function currentLibrarySelectedIds(){
    const ids=[...librarySelectedIds];
    const valid=libraryProjection?ids.filter(id=>{const r=libraryProjection.routes.get(activeFingerprint+'/document/'+id);return r?.kind==='document'&&r.identityRef===activeFingerprint;}):ids;
    return valid.sort();
  }
  // REQ-PAP-359 / DET-PAP-352 (issue #1729): the kind being created, or null,
  // and the Progress indicator that names the step while it is.
  let libraryCreating = null, librarySpaceProgressNode = null;
  let librarySpaceSources = new Map();
  const librarySpaceCameras = new Map();
  const renderedLibraryChatPresentations = new WeakMap();
  const renderedLibraryChatMessages = new WeakMap();
  const workspaceData = window.PapyrusLibraryWorkspace;
  let librarySummaryLanguageAcknowledged=null;
  async function synchronizeLibrarySummaryLanguage(language=localeStore.get()) {
    const identity=activeFingerprint;
    const result=await workspaceData.synchronizeLanguage(api,{identity,language,isCurrent:()=>activeFingerprint===identity});
    if(librarySummaryLanguageAcknowledged?.identity!==identity||librarySummaryLanguageAcknowledged?.language!==language){
      librarySummaryLanguageAcknowledged={identity,language};
      // REQ-PAP-357 / UT-PAP-655: retire presented Library prose when a
      // backend acknowledgment changes before the visible locale can commit.
      if(libraryWorkspaceVisible)await refreshLibraryWorkspace();
    }
    return result;
  }
  function librarySummaryLabels(language=localeStore.get()) {
    return {language,synchronized:librarySummaryLanguageAcknowledged?.identity===activeFingerprint&&librarySummaryLanguageAcknowledged?.language===language,
      current:t('library.summary'),stale:t('library.summaryStale'),pending:t('library.summaryPending'),
      partial:t('preparation.state.partial'),failed:t('preparation.state.failed'),empty:t('library.noDocuments'),
      unavailable:t('library.summaryPending'),ineligible:t('library.summaryPending'),emptyText:t('library.noDocuments')};
  }

  // REQ-PAP-359 / DET-PAP-352: the shared Header Bar owns Library tools;
  // retained document header data is restored simply by leaving this scope.
  function libraryHeaderProjection() {
    return {
      // REQ-PAP-367 / DET-PAP-362 (issue #1409): the title row names the Library by its rail name.
      title:'',documentIdentityVisible:false,twoRow:false,
      workspaceIdentity:Signal.editableLabel({document,tagName:'h1',text:t('rail.library'),readOnly:true,typography:'lead',attributes:{id:'library-workspace-title'}}),
      versionBadge:null,exportBadge:null,tools:libraryWorkspaceTools,toolsPresentation:'inline',
      designSelect:{visible:false},history:{visible:false},actions:{},
      share:{visible:false},people:{visible:false},peers:{visible:false},outgoingQueue:{visible:false},
      sharing:{newCount:0,attentionCount:0},providerKeys:{visible:false},plugins:{visible:false},
      firstOpen:{visible:false},language:{visible:false},mode:headerModel.mode,designs:{visible:false},dropHint:false,
      settings:headerModel.settings,
      chatToggle:{...headerModel.chatToggle,visible:true,label:t('header.chatToggle'),compactOnly:false},
      // REQ-PAP-359 / DET-PAP-352: Papyrus owns the guarded return to the
      // captured document; a second Return action would duplicate navigation.
      viewActions:null,
    };
  }

  function librarySpaceCameraKey() { return activeFingerprint+':'+librarySpaceAll+':'+librarySpaceArchived; }
  function readLibraryArchivePreference(identity=activeFingerprint) {
    try{return localStorage.getItem('papyrus-library-show-archived:'+identity)==='true';}catch{return false;}
  }
  function writeLibraryArchivePreference(value,identity=activeFingerprint) {
    if(typeof value!=='boolean')throw new TypeError('Invalid archive preference');
    try{localStorage.setItem('papyrus-library-show-archived:'+identity,String(value));}catch{}
    return value;
  }
  function rememberLibrarySpaceCamera() {
    if(!librarySpace)return;
    const state=librarySpace.controller.snapshot();
    const selection={focusId:state.focusId,expandedFolderIds:state.expandedFolderIds,treeWidth:state.treeWidth};
    librarySpaceCameras.set(librarySpaceCameraKey(),selection);
    try{localStorage.setItem('papyrus-library-tree-selection:'+librarySpaceCameraKey(),JSON.stringify(selection));}catch{}
  }

  function disposeLibrarySpace() {
    clearTimeout(librarySummaryTimer);librarySummaryTimer=null;
    librarySpace?.controller.destroy();libraryInsight?.controller.destroy();
    librarySpace=null;libraryInsight=null;libraryProjection=null;
    for(const entry of librarySpaceSources.values()){entry.closed=true;clearTimeout(entry.timer);entry.abort?.abort();if(entry.url)URL.revokeObjectURL(entry.url);}
    librarySpaceSources.clear();
  }
  function hideLibraryWorkspace(options={}) {
    if(!libraryWorkspaceVisible){if(libraryOpening){libraryOpening=false;++libraryEntryGeneration;}return true;}
    if(contentTurnSession?.contentOwner?.ownsView()){status(t('library.conversationActive'),true);return false;}
    captureConversationView();rememberLibraryDraft(chatinput.value);void persistLibraryDraft();
    conversationGeneration++;helperEventsController?.abort();resetConversationProjection();
    rememberLibrarySpaceCamera();libraryWorkspaceVisible=false;libraryConversationReadOnly=false;libraryWorkspaceTools=null;librarySpaceSelection=null;++librarySpaceRequest;++librarySpaceSearch;
    clearTimeout(librarySpaceSearchTimer);disposeLibrarySpace();
    el('library-workspace').hidden=true;document.body.classList.remove('library-workspace-open');
    document.querySelector('.document-viewport').hidden=false;
    const saved=libraryConversationSaved;libraryConversationSaved=null;
    if(current){projectDocumentProfile(current.id);restoreConversationView();}else{currentModel=newDocumentDefault?newDocumentDefault.model:null;setWorkspaceComposerDraft(saved?.draft||'',saved?.placeholder||CHAT_PLACEHOLDER);}
    renderHeader();renderChat();syncDialogModelPicker();renderModelReadiness();updateCommentControl();updateEditingControl();updateChatComposer({});
    // REQ-PAP-366: a turn that ran while the Library was the view may have
    // changed this document; present it afresh instead of restoring the old view.
    const turnRan=current&&(libraryEntryTurnDocument===current.id||documentTurn(current.id));libraryEntryTurnDocument=null;
    if(options.restore!==false&&turnRan){void openDoc(current.id).catch(error=>status(error.message,true));return true;}
    if(options.restore!==false){const owner=activeConversationBinding();if(current)void Promise.all([loadHistory(current.id),refreshSources()]).then(()=>{if(owner.ownsView())reconcileTurnComposer();});else{chatlog.replaceChildren();chatSources=[];renderSources();reconcileTurnComposer();
      // REQ-PAP-366: the active document was closed from My current work; present its successor now.
      if(workspaceState.activeDocumentId)void openDoc(workspaceState.activeDocumentId).catch(error=>status(error.message,true));}}
    return true;
  }
  function librarySpaceMessage(text,kind='info',retry=null) {
    if(!librarySpaceFeedback)return;
    // Issue #1729: a creation's Progress indicator stays until the creation
    // ends; only an error may replace it.
    if(kind!=='error'&&librarySpaceProgressNode&&librarySpaceProgressNode.parentNode===librarySpaceFeedback)return;
    librarySpaceFeedback.replaceChildren(...[text?Signal.snackbar({document,text,kind}):null,retry?Signal.button({document,text:t('library.workspaceRetry'),onClick:retry}):null].filter(Boolean));
  }
  function librarySpaceProgress(label) {
    const mounted=librarySpaceProgressNode;librarySpaceProgressNode=null;
    if(mounted)mounted.remove();
    if(!label||!librarySpaceFeedback)return;
    librarySpaceProgressNode=Signal.progress({document,label,attributes:{'data-library-creating':'true'}});
    librarySpaceFeedback.replaceChildren(librarySpaceProgressNode);
  }
  async function showLibraryWorkspace() {
    if(libraryWorkspaceVisible||libraryOpening)return;
    // REQ-PAP-366: My current work stays reachable while documents are being worked on.
    if(contentTurnSession){status(t('library.conversationActive'),true);return;}
    // Speech writes into the shared composer; the Library's composer must not receive it (REQ-PAP-283).
    if(speechOwnsActiveDocument()){status(t('library.speechLocked'),true);return;}
    if(designWorkspaceEntering())return;
    if(designWorkspaceOpen()){await closeDesignWorkspace();if(designWorkspaceOpen())return;}
    captureConversationView();
    libraryConversationSaved={draft:chatinput.value,placeholder:chatinput.placeholder};
    const entry=++libraryEntryGeneration,identity=activeFingerprint;libraryOpening=true;
    let view,readOnlyReason=null;
    libraryConversationReadOnly=false;
    try{
      try{
        view=await api('/library/workspaces',{method:'POST'});
      }catch(error){
        // Issue #2459 / REQ-PAP-359: when protected storage is read-only,
        // still open the Library for browsing via the non-mutating GET view.
        if(error?.status!==409)throw error;
        readOnlyReason=error.message;
        view=await api('/library/workspaces/current');
        libraryConversationReadOnly=true;
      }
    }finally{if(entry===libraryEntryGeneration)libraryOpening=false;}
    if(entry!==libraryEntryGeneration||identity!==activeFingerprint)return;
    if(view.identity_ref!==identity)throw new Error(t('library.failed'));
    // REQ-PAP-366: entering from a document lands on My current work.
    const requestedFolder=pendingLibraryFolderId;pendingLibraryFolderId=null;
    libraryEnterCurrentWork=!requestedFolder&&workspaceState.entries.length>0;currentWorkCaptured=null;currentWorkSignature='';
    libraryEntryTurnDocument=current&&documentTurn(current.id)?current.id:null;
    libraryConversationView=view;hideReferenceWorkspace();setDrawers(false,false);
    libraryWorkspaceVisible=true;document.body.classList.add('library-workspace-open');
    const mount=el('library-workspace');mount.hidden=false;
    librarySpaceQuery=requestedFolder?'':(sidebarModel.search.query||librarySpaceQuery);
    librarySpaceArchived=readLibraryArchivePreference(identity);
    updateSidebar({showArchived:librarySpaceArchived});
    const search=Signal.field({document,type:'search',label:t('search.label'),placeholder:t('search.placeholder'),value:librarySpaceQuery,
      attributes:{id:'library-workspace-search'},onInput:event=>{
        librarySpaceQuery=event.target.value;++librarySpaceSearch;
        clearTimeout(librarySpaceSearchTimer);
        // REQ-PAP-359 / UT-PAP-660: short input restores feedback before
        // another pointer action; only actual searches need the debounce.
        if(Array.from(librarySpaceQuery.trim()).length<2){void searchLibrarySpace();return;}
        if(librarySpace)librarySpace.controller.setMatches([],{query:librarySpaceQuery.trim()});
        librarySpaceSearchTimer=setTimeout(()=>searchLibrarySpace(),180);
      }});
    const all=Signal.switchControl({document,label:t('search.allIdentities'),checked:librarySpaceAll,attributes:{id:'library-workspace-all'},
      onChange:async value=>{rememberLibrarySpaceCamera();librarySpaceAll=value;try{localStorage.setItem(SEARCH_SCOPE_KEY,String(value));}catch{}updateSidebar({search:{...sidebarModel.search,allIdentities:value}});await refreshLibraryWorkspace();}});
    const archive=libraryTreeArchiveControl=Signal.switchControl({document,label:t('list.showArchived'),checked:librarySpaceArchived,attributes:{id:'library-workspace-archived'},
      onChange:async value=>{rememberLibrarySpaceCamera();librarySpaceArchived=writeLibraryArchivePreference(value);updateSidebar({showArchived:value});await refreshLibraryWorkspace();}});
    libraryWorkspaceTools=[Signal.fieldGroup({control:search}),all];
    librarySpaceFeedback=Signal.node('div',{document,attributes:{id:'library-workspace-feedback','aria-live':'polite'}});
    librarySpaceSelection=Signal.node('div',{document,attributes:{id:'library-workspace-selection',hidden:true}});
    librarySpaceStage=Signal.node('div',{document,attributes:{id:'library-workspace-stage'}});
    if(librarySelectedIdentity!==identity){librarySelectedIdentity=identity;librarySelectedIds=new Set(Array.isArray(view.selected_ids)?view.selected_ids:[]);}
    mount.replaceChildren(librarySpaceFeedback,librarySpaceSelection,librarySpaceStage);renderHeader();
    // Issue #1729: a creation that outlives a Library visit keeps its indicator.
    if(libraryCreating)librarySpaceProgress(libraryCreatingLabel());
    await startLibraryConversation();
    await refreshLibraryWorkspace({ selectFolderId: requestedFolder });
    if(libraryConversationReadOnly&&readOnlyReason)librarySpaceMessage(readOnlyReason,'info');
  }
  function libraryFolderAncestors(tree, targetId) {
    if (!tree || !targetId) return null;
    const walk = (node, trail) => {
      if (!node?.scope) return null;
      if (node.scope.id === targetId) return trail;
      const nextTrail = node.scope.id === 'identities' ? trail : [...trail, node.scope.id];
      for (const child of node.children || []) {
        const found = walk(child, nextTrail);
        if (found) return found;
      }
      return null;
    };
    return walk(tree, []);
  }
  async function openLibraryFolder(folderId) {
    if (!folderId) return showLibraryWorkspace();
    if (libraryWorkspaceVisible) {
      const targetRouteId = activeFingerprint + '/folder/' + folderId;
      librarySpaceQuery = ''; ++librarySpaceSearch; clearTimeout(librarySpaceSearchTimer);
      const searchInput = el('library-workspace-search');
      if (searchInput) searchInput.value = '';
      librarySpaceMessage('');
      if (librarySpace?.controller.snapshot().focusId !== targetRouteId) {
        librarySpace?.controller.selectFolder(targetRouteId);
      }
      librarySpace?.querySelector?.('[data-folder-row="' + targetRouteId + '"]')?.scrollIntoView?.({ block: 'nearest' });
      setDrawers(false, false);
      return;
    }
    pendingLibraryFolderId = folderId;
    try {
      await showLibraryWorkspace();
    } finally {
      if (pendingLibraryFolderId === folderId) pendingLibraryFolderId = null;
    }
  }
  // REQ-PAP-356 / DET-PAP-349: a persistence/content adapter for the same composer.
  async function startLibraryConversation(){
    conversationGeneration++;resetConversationProjection();hideReviewPane();
    const owner=activeConversationBinding();
    if(libraryConversationReadOnly){
      currentModel=conversationChoice()?.model||null;updateCommentControl();updateEditingControl();renderChat();syncDialogModelPicker();renderModelReadiness();
      chatSources=[];renderSources();setWorkspaceComposerDraft(libraryConversationView.composer_draft||'',t('library.conversationPrompt'));
      if(libraryConversationView.id){
        await Promise.all([loadHistory(owner.id,libraryConversationAdapter()),refreshSources()]).catch(()=>{});
      }else{
        chatlog.replaceChildren();
      }
      if(owner.ownsView()){setChatEnabled(false);reconcileTurnComposer();}
      return;
    }
    // Without a saved default there is no model to give the Library yet; the
    // composer then asks for one, as a new document does.
    const savedChoice=DocumentWorkspace.cleanChoice(libraryConversationView.model_selection);
    if(!savedChoice&&newDocumentDefault)await persistConversationChoice(newDocumentDefault,owner);
    if(!owner.ownsView())return;
    currentModel=conversationChoice()?.model||null;updateCommentControl();updateEditingControl();renderChat();syncDialogModelPicker();renderModelReadiness();
    chatSources=[];renderSources();setWorkspaceComposerDraft(libraryConversationView.composer_draft,t('library.conversationPrompt'));
    await Promise.all([loadHistory(owner.id,libraryConversationAdapter()),refreshSources()]);
    if(owner.ownsView()){setChatEnabled(true);reconcileTurnComposer();refreshModelSubmissionAvailability();}
  }
  function rememberLibraryDraft(value){
    if(libraryConversationReadOnly||!libraryConversationView?.id)return;
    if(!libraryWorkspaceVisible||!libraryConversationView||libraryConversationView.composer_draft===value)return;
    ++libraryDraftRevision;
    libraryConversationView.composer_draft=value;clearTimeout(libraryDraftTimer);
    libraryDraftTimer=setTimeout(()=>void persistLibraryDraft(),250);
  }
  function persistLibraryDraft(){
    clearTimeout(libraryDraftTimer);const view=libraryConversationView;
    if(libraryConversationReadOnly||!view?.id)return Promise.resolve(true);
    const body={composer_draft:view.composer_draft},identity=view.identity_ref;
    const write=libraryDraftWrites.catch(()=>{}).then(async()=>{
      if(identity!==activeFingerprint)return false;
      await api('/library/workspaces/'+view.id+'/preferences',{method:'PATCH',body:JSON.stringify(body)});return true;
    });libraryDraftWrites=write;return write;
  }
  // REQ-PAP-356 / DET-PAP-349 (issue #1462): delete the Library chat to start over.
  async function deleteLibraryChat(){
    if(libraryConversationReadOnly||!libraryWorkspaceVisible||!libraryConversationView?.id)return false;
    if(contentTurnSession?.contentOwner?.ownsView()){status(t('library.conversationActive'),true);return false;}
    if(!(await appConfirm(t('library.deleteChatDetail'),t('confirm.yesDelete'),t('confirm.noKeep'),'danger-primary',true,t('library.deleteChatPrompt'))))return false;
    const owner=activeConversationBinding();
    if(!owner.ownsView()||owner.kind!=='libraryWorkspace')return false;
    try{
      const view=await api(owner.apiBase+'/conversation',{method:'DELETE',body:JSON.stringify({binding_generation:libraryConversationView.binding_generation})});
      if(!owner.ownsView())return false;
      libraryConversationView={...view,composer_draft:libraryConversationView.composer_draft};
      await loadHistory(owner.id,libraryConversationAdapter());
      if(owner.ownsView()){reconcileTurnComposer();status(t('library.chatDeleted'));}
      return true;
    }catch(error){status(error.message,true);return false;}
  }
  function libraryConversationAdapter(){
    const binding=activeConversationBinding(),id=binding.id;
    let destination=null;
    return {id,apiBase:binding.apiBase,ownsView:binding.ownsView,
      requestFields:()=>({binding_generation:libraryConversationView.binding_generation}),
      async prepare(){
        if((typeof libraryConversationReadOnly!=='undefined'&&libraryConversationReadOnly)||!libraryConversationView?.id)return false;
        await persistLibraryDraft();await conversationChoiceWrites;
        if(!this.ownsView())return false;
        const focus=librarySpace?.controller.snapshot().focusId,route=libraryProjection?.routes.get(focus);
        if(route&&!route.active){status(t('library.conversationActive'),true);return false;}
        const selectedIds=typeof currentLibrarySelectedIds==='function'?currentLibrarySelectedIds():[];
        const view=await api(this.apiBase+'/binding',{method:'PATCH',body:JSON.stringify({binding_generation:libraryConversationView.binding_generation,folder_id:route?.folderId||null,query:librarySpaceQuery,selected_ids:selectedIds})});
        if(!this.ownsView())return false;
        libraryConversationView={...view,composer_draft:libraryConversationView.composer_draft};
        return this.ownsView();
      },
      async history(){return (await api(this.apiBase+'/conversation')).history;},
      async refresh(){if(this.ownsView()){await refreshLibraryWorkspace();await loadHistory(id,this);}},
      async refreshContent(){if(this.ownsView())await refreshLibraryWorkspace();},
      changedMessage:()=>t('chat.updated'),unchangedMessage:()=>t('chat.noReply'),
      onLibraryItems(event){
        if(!this.ownsView()||event?.workspace_id!==id||event?.binding_generation!==libraryConversationView.binding_generation||!event.presentation)return;
        if(event.presentation.show_in_library!==false)showLibraryChatPresentation(event.presentation);
      },
      renderLibraryItems(presentation){return renderLibraryChatItems(presentation);},
      onContentResult(value){if(value?.id===id&&value.binding_generation===libraryConversationView.binding_generation)destination=value.destination;},
      destination:()=>destination,
      async navigationRequest(event){
        let allowed=false,reason=t('library.conversationActive');
        try{
          if(!this.ownsView()||event.workspace_id!==id||event.identity_ref!==binding.identity||event.binding_generation!==libraryConversationView.binding_generation)throw new Error(reason);
          if(!documentSwitchAllowed(event.document_id))throw new Error(t('workspace.speechLocked'));
          const doc=await api('/documents/'+encodeURIComponent(event.document_id));
          if(doc.id!==event.document_id||versionTokens.get(doc.id)!==event.revision)throw new Error(t('library.failed'));
          if(!doc.immutable)await Promise.all([fetchDesignCss(doc.design),readConversationHistory(doc.id),api('/documents/'+encodeURIComponent(doc.id)+'/sources')]);
          allowed=this.ownsView()&&Boolean(contentTurnSession)&&!contentTurnSession.controller.signal.aborted;reason=allowed?'':reason;
        }catch(error){reason=error.message;}
        await api(this.apiBase+'/navigation/'+encodeURIComponent(event.request_id),{method:'POST',body:JSON.stringify({binding_generation:event.binding_generation,allowed,reason})});
      }};
  }
  async function sendLibraryChat(message,skill=null,richOptions=null){
    if(libraryConversationReadOnly||!libraryWorkspaceVisible||!libraryConversationView?.id)return false;
    // REQ-PAP-366: document turns keep running while the Library is open; its own conversation waits.
    if(documentTurns.size){status(t('currentWork.libraryChatBusy'),true);return false;}
    if(streaming||helpersWorking)return false;
    if(!selectedModelIsAvailable()){status(t('load.labelKeyMissing',{label:currentModel||''}),true);return false;}
    const adapter=libraryConversationAdapter(),submission=++librarySubmissionGeneration;
    // REQ-PAP-356/361: execution uses a transformed skill instruction, while
    // failed admission restores the original structured authored request.
    const rawMessage=chatinput.value||message;
    const capturedDraft=chatinput.value&&typeof captureConversationView==='function'?captureConversationView().draft:null;
    const rawDraft=capturedDraft?{parts:capturedDraft.parts.map(part=>({...part})),caret:capturedDraft.caret}:null;
    rememberLibraryDraft('');setWorkspaceComposerDraft('',t('library.conversationPrompt'));
    const draftRevision=libraryDraftRevision;
    const currentSubmission=()=>adapter.ownsView()&&submission===librarySubmissionGeneration;
    let result,draftFinalized=false;
    // REQ-PAP-356 / UT-PAP-654: shared terminal settlement owns this
    // single decision/save before Send returns. Later refresh/catch tails
    // cannot restore text into the next input dispatch window.
    adapter.settleDraft=async outcome=>{
      if(draftFinalized)return;
      draftFinalized=true;result=outcome;
      if(!currentSubmission())return;
      if(!result?.completed&&draftRevision===libraryDraftRevision
        &&chatinput.value===''&&libraryConversationView.composer_draft===''){
        rememberLibraryDraft(rawMessage);setWorkspaceComposerDraft(rawMessage,t('library.conversationPrompt'));
        if(rawDraft){conversationState().draft=rawDraft;restoreConversationView();}
      }
      await persistLibraryDraft();
    };
    try{
      const outcome=await sendChat(message,null,skill,null,null,null,adapter,null,null,null,richOptions);
      if(!draftFinalized)await adapter.settleDraft(outcome);
      const destination=adapter.destination();
      if(result?.completed&&currentSubmission()&&destination?.kind==='document'&&destination.identity_ref===activeFingerprint){
        await openDoc(destination.document_id,{ownsOrigin:currentSubmission});
        // Issue #1443 / REQ-PAP-356: document work handed over by the Library
        // starts in the opened document's own conversation, once, only while
        // that document is still the one the author is looking at.
        const request=workspaceData.libraryHandoff(destination,{identity:activeFingerprint,current:current?.id===destination.document_id&&!libraryWorkspaceVisible});
        if(request)await sendChat(request);
      }
    }catch(error){
      // Preserve the original failure if saving eligible retry text also fails.
      // Fallback is only for shared admission that never allocated a turn.
      if(!draftFinalized&&contentTurnSession?.contentOwner!==adapter){
        try{await adapter.settleDraft(result);}catch{}
      }
      throw error;
    }
    return result;
  }
  async function refreshLibraryWorkspace({ selectFolderId = null } = {}) {
    if(!libraryWorkspaceVisible)return;
    const ticket=++librarySpaceRequest,identity=activeFingerprint,scope=librarySpaceAll?'all':'active',archived=librarySpaceArchived,language=localeStore.get(),acknowledgment=librarySummaryLanguageAcknowledged;
    const alive=()=>libraryWorkspaceVisible&&ticket===librarySpaceRequest&&identity===activeFingerprint&&localeStore.get()===language&&librarySummaryLanguageAcknowledged===acknowledgment;
    try{
      librarySpaceMessage(t('library.preparing'));
      const payload=await api('/library/workspace?scope='+scope+'&archived='+archived);
      if(!alive())return;
      if(payload.active_identity!==identity)throw new Error(t('library.failed'));
      const projection=workspaceData.project(payload,{...librarySummaryLabels(language),library:t('library.treeRoot'),allIdentities:t('search.allIdentities'),unnamedIdentity:t('identity.unnamed'),summaryPending:t('library.summaryPending')});
      rememberLibrarySpaceCamera();
      let selection=librarySpaceCameras.get(librarySpaceCameraKey());
      if(!selection)try{selection=JSON.parse(localStorage.getItem('papyrus-library-tree-selection:'+librarySpaceCameraKey())||'null');}catch{}
      const priorCurated=!librarySpaceQuery.trim()?librarySpace?.controller.snapshot().curatedView:null;
      disposeLibrarySpace();libraryProjection=projection;
      const targetRouteId=selectFolderId?identity+'/folder/'+selectFolderId:null;
      const targetAncestors=targetRouteId&&projection.routes.has(targetRouteId)?libraryFolderAncestors(projection.tree,targetRouteId):null;
      // REQ-PAP-366: the Library returns to where the author was; with nothing
      // remembered and documents open, it starts on My current work.
      const initial=targetAncestors
        ?{...(selection||{}),focusId:targetRouteId,expandedFolderIds:[...new Set([...(selection?.expandedFolderIds||[identity+'/folder/root']),...targetAncestors])]}
        :(libraryEnterCurrentWork&&!selection?.focusId?{...(selection||{}),focusId:'current-work'}:selection||{});
      libraryEnterCurrentWork=false;
      libraryFocus=initial.focusId||null;
      librarySpace=Signal.libraryTreeWorkspace({document,tree:projection.tree,activeRootId:activeFingerprint+'/folder/root',initial,archiveControl:libraryTreeArchiveControl,actionsDisabled:Boolean(libraryCreating),
        currentWork:currentWorkModel(ticket,libraryFocus==='current-work'&&!currentWorkCaptured),
        labels:{library:t('library.treeRoot'),folders:t('folders.root'),resize:t('library.resize'),summaryPending:t('library.summaryPending'),folderDocuments:count=>t('library.folderDocuments',{count}) /* REQ-PAP-359, issue #1611 */,addDocument:t('list.newDocument'),addFolder:t('list.newFolder'),empty:t('library.noDocuments'),move:t('library.move'),moveToIdentity:t('library.moveToIdentity'),rename:t('library.rename'),delete:t('action.delete'),clearChatSelection:t('library.chatItems.clearView'),renameHint:t('inlineName.editableHint'),renameCommit:{label:t('folders.namePrompt'),saveLabel:t('inlineName.save'),cancelLabel:t('inlineName.cancel'),busyLabel:t('folders.renaming') /* REQ-PAP-346: folder copy names renaming */,emptyError:t('inlineName.errorEmpty'),tooLongError:t('inlineName.errorTooLong')},createCommit:{label:t('folders.namePrompt'),saveLabel:t('inlineName.save'),cancelLabel:t('inlineName.cancel'),busyLabel:t('library.creatingFolder'),emptyError:t('inlineName.errorEmpty'),tooLongError:t('inlineName.errorTooLong')}},
        createPreview:({id,path})=>librarySpacePreview(id,ticket,path),
        folderActions:scope=>({onAddDocument:item=>createLibrarySpaceItem(item.id,'document'),onAddFolder:item=>createLibrarySpaceItem(item.id,'folder'),
          onRename:(item,name)=>renameLibraryTreeEntry(item.id,name),...(workspaceData.moveDestinations(projection,scope.id).length?{onMove:item=>moveLibraryTreeEntry(item.id)}:{}),
          ...(typeof libraryMoveTargetsExist==='function'&&libraryMoveTargetsExist()?{onMoveToIdentity:item=>moveLibraryEntryToIdentity(item.id)}:{}),
          onDelete:item=>librarySpaceMutation(item.id,route=>libraryLive.deleteFolder(route.folderId,{id:route.folderId,name:route.title}))}),
        onChange:state=>{rememberLibrarySpaceCamera();if(state.focusId==='current-work'&&libraryFocus!=='current-work'){libraryFocus=state.focusId;refreshCurrentWork(true);}libraryFocus=state.focusId;}});
      const query=librarySpaceQuery.trim();if(Array.from(query).length>=2)librarySpace.controller.setMatches([],{query});
      librarySpaceStage.replaceChildren(librarySpace);
      if(targetAncestors){
        rememberLibrarySpaceCamera();
        librarySpace.querySelector?.('[data-folder-row="'+targetRouteId+'"]')?.scrollIntoView?.({block:'nearest'});
      }
      await searchLibrarySpace();
      if(!targetAncestors&&priorCurated&&!librarySpaceQuery.trim()){
        const validIds=priorCurated.ids.filter(id=>projection.routes.has(id));
        if(validIds.length)librarySpace.controller.setCuratedView({heading:priorCurated.heading,ids:validIds});
      }
      pruneLibrarySelection();
      syncLibrarySelectionUi();
      scheduleLibraryFolderSummaries(ticket);
    }catch(error){if(alive())librarySpaceMessage(t('library.workspaceUnavailable')+': '+error.message,'error',refreshLibraryWorkspace);}
  }
  // REQ-PAP-358 / UT-PAP-656: successful and failed cache reads publish the
  // same projection to the region and its already-open inspection.
  function publishLibraryFolderSummary(space,id,summary) {
    space.controller.setSummary(id,summary);
    const item=libraryInsight?.controller.item;
    if(item&&item.id===id){
      const heading=[...space.querySelectorAll('[data-folder-id]')].find(node=>node.dataset.folderId===item.id);
      if(heading)libraryInsight.controller.show({...item,summary},{anchor:heading,connectionTarget:heading.closest('.library-space__scope'),returnFocus:heading});
    }
  }
  function scheduleLibraryFolderSummaries(ticket) {
    clearTimeout(librarySummaryTimer);
    // Issue #2459: pause background folder-summary polling while hidden.
    if(typeof document!=='undefined'&&document.hidden===true)return;
    librarySummaryTimer=setTimeout(async()=>{
      if(typeof document!=='undefined'&&document.hidden===true)return;
      const projection=libraryProjection,space=librarySpace,language=localeStore.get(),acknowledgment=librarySummaryLanguageAcknowledged;
      const alive=()=>libraryWorkspaceVisible&&ticket===librarySpaceRequest&&space===librarySpace&&projection===libraryProjection&&localeStore.get()===language&&librarySummaryLanguageAcknowledged===acknowledgment;
      if(!alive())return;
      try{
        const payload=await api('/library/folder-summaries?scope='+projection.scope);
        if(!alive()||payload.active_identity!==projection.identity||payload.scope!==projection.scope)return;
        for(const profile of payload.identities)for(const value of profile.summaries){
          const ownerId=profile.fingerprint+'/folder/'+(value.scope.folder_id||'root'),route=projection.routes.get(ownerId),direct=value.scope.kind==='direct';
          if(!route)continue;
          const id=ownerId+(direct?'/documents':''),summary=workspaceData.folderSummary(value,route.identityRef,route.folderId,librarySummaryLabels(language),direct?'direct':route.folderId?'folder':'root');
          publishLibraryFolderSummary(space,id,summary);
        }
      }catch{
        if(alive())for(const [id,route] of projection.routes)if(route.kind==='folder')for(const scopeId of [id,id+'/documents'])publishLibraryFolderSummary(space,scopeId,{state:'unavailable',label:t('library.summaryPending'),text:null});
      }
      if(alive())scheduleLibraryFolderSummaries(ticket);
    },2000);
  }
  async function searchLibrarySpace() {
    if(!libraryWorkspaceVisible||!libraryProjection||!librarySpace)return;
    const ticket=++librarySpaceSearch,owner=libraryProjection,space=librarySpace,query=librarySpaceQuery.trim();
    clearTimeout(librarySpaceSearchTimer);
    const alive=()=>libraryWorkspaceVisible&&ticket===librarySpaceSearch&&owner===libraryProjection&&space===librarySpace;
    if(Array.from(query).length<2){space.controller.setMatches([],{query:''});librarySpaceMessage(query?t('search.minimum'):'');return;}
    librarySpaceMessage(t('search.searching'));space.controller.setMatches([],{query});
    try{
      const response=await api('/library/search?q='+encodeURIComponent(query)+'&scope='+owner.scope+'&archived='+owner.includeArchived+'&limit=50');
      if(!alive())return;
      const matches=workspaceData.matchingIds(owner,response);space.controller.setMatches(matches,{query});
      const projected=projectSearchState(response,response.results||[]);
      librarySpaceMessage(projected.statusText||(matches.length?'':projected.emptyTitle),projected.state.endsWith('error')?'error':'info',
        projected.actionKind?()=>retryLibrarySpaceSearch(projected.actionKind):null);
      if(projected.preparing.length)librarySpaceSearchTimer=setTimeout(searchLibrarySpace,500);
    }catch(error){if(alive())librarySpaceMessage(t('search.queryFailed')+': '+error.message,'error',searchLibrarySpace);}
  }
  async function retryLibrarySpaceSearch(kind) {
    if(kind==='index')try{await api('/library/search/rebuild?scope='+libraryProjection.scope,{method:'POST'});}catch(error){librarySpaceMessage(error.message,'error',()=>retryLibrarySpaceSearch(kind));return;}
    await searchLibrarySpace();
  }
  // REQ-PAP-366 / DET-PAP-360 (issue #1185): My current work projects the
  // workspace controller's entries; it keeps no copy of them.
  const currentWorkGroupKey=()=>'papyrus-current-work-grouped:'+activeFingerprint;
  function currentWorkGrouped(){try{return localStorage.getItem(currentWorkGroupKey())!=='false';}catch{return true;}}
  function currentWorkEntries(){
    return workspaceState.entries.map(entry=>({documentId:entry.documentId,title:entry.title||workspaceMetadata.get(entry.documentId)?.title||t('docactions.untitled'),
      activity:documentTurn(entry.documentId)?'busy':['completed','attention'].includes(entry.activity)?entry.activity:'idle',readOnly:Boolean(workspaceMetadata.get(entry.documentId)?.immutable)}));
  }
  function currentWorkLabels(){
    return {working:t('workspace.working'),completed:t('workspace.readyReview'),attention:t('workspace.needsAttention'),received:t('currentWork.received'),
      needsYou:t('currentWork.needsYou'),workingSection:t('currentWork.working'),open:t('currentWork.open'),
      supporting:({count,needsYou})=>[t('currentWork.summary',{count}),needsYou?t('currentWork.needYou',{count:needsYou}):null].filter(Boolean).join(' · ')};
  }
  const currentWorkInputs=entries=>JSON.stringify([currentWorkGrouped(),entries,workspaceState.activeDocumentId,entries.map(entry=>workspaceVersions.get(entry.documentId)?.text||'')]);
  function currentWorkModel(ticket,recapture=false){
    const grouped=currentWorkGrouped(),labels=currentWorkLabels(),entries=currentWorkEntries();
    const projection=workspaceData.currentWork(entries,{grouped,captured:recapture?null:currentWorkCaptured,labels});
    currentWorkCaptured=projection.captured;
    currentWorkSignature=currentWorkInputs(entries);
    const grouping=Signal.switchControl({document,label:t('workspace.groupActivity'),checked:grouped,attributes:{id:'current-work-grouping'},
      onChange:value=>{try{localStorage.setItem(currentWorkGroupKey(),String(Boolean(value)));}catch{}refreshCurrentWork(true);}});
    return {title:t('currentWork.title'),supporting:projection.supporting,controls:grouping,count:projection.count,needsYou:projection.needsYou,
      countLabel:[t('currentWork.summary',{count:projection.count}),projection.needsYou?t('currentWork.needYou',{count:projection.needsYou}):null].filter(Boolean).join(', '),
      sections:projection.sections.map(section=>({id:section.id,title:section.title,ids:section.documentIds})),
      empty:{title:t('currentWork.emptyTitle'),supporting:t('currentWork.emptyText')},
      createPreview:id=>currentWorkPreview(id,ticket)};
  }
  // Activity, title, version and entry changes update My current work in place.
  function refreshCurrentWork(recapture=false){
    if(!libraryWorkspaceVisible||!librarySpace)return;
    if(!recapture&&currentWorkInputs(currentWorkEntries())===currentWorkSignature)return;
    librarySpace.controller.setCurrentWork(currentWorkModel(librarySpaceRequest,recapture));
  }
  function libraryPathFor(routeId){
    const walk=(node,trail)=>{
      // The all-identities wrapper is navigation only; the active library root reads "my library".
      const label=node.scope.id==='identities'?null:node.scope.id===activeFingerprint+'/folder/root'?t('library.treeRoot'):node.scope.title;
      const here=label?[...trail,label]:trail;
      if(node.documents.some(item=>item.id===routeId))return here;
      for(const child of node.children){const found=walk(child,here);if(found)return found;}
      return null;
    };
    const path=libraryProjection?walk(libraryProjection.tree,[]):null;
    return path?path.join(' / '):null;
  }
  function libraryChatLiveLookups(){
    if(!libraryProjection)return {liveDocuments:null,liveFolders:null,includeArchived:librarySpaceArchived,activeIdentity:activeFingerprint};
    const liveDocuments=new Map(),liveFolders=new Map();
    const walk=(node,trail)=>{
      const isWrapper=node.scope.id==='identities';
      const isActiveRoot=node.scope.id===activeFingerprint+'/folder/root';
      const route=libraryProjection.routes.get(node.scope.id);
      if(!isWrapper&&!isActiveRoot&&(!route||route.identityRef!==activeFingerprint))return;
      if(route?.kind==='folder'&&route.folderId){
        liveFolders.set(route.folderId,{title:node.scope.title,path:trail.length?trail.join(' / '):null});
      }
      const here=isWrapper||isActiveRoot?trail:[...trail,node.scope.title];
      for(const doc of node.documents){
        const docRoute=libraryProjection.routes.get(doc.id);
        if(docRoute?.kind==='document'&&docRoute.identityRef===activeFingerprint){
          liveDocuments.set(docRoute.documentId,{title:docRoute.meta.title,path:here.length?here.join(' / '):null,archived:Boolean(docRoute.meta.archived),immutable:Boolean(docRoute.meta.immutable)});
        }
      }
      for(const child of node.children)walk(child,here);
    };
    walk(libraryProjection.tree,[]);
    return {liveDocuments,liveFolders,includeArchived:librarySpaceArchived,activeIdentity:activeFingerprint,selectedIds:librarySelectedIds};
  }
  function libraryChatCallbacks(presentation){
    return {
      document,Signal,t,
      onOpenDocument:id=>{if(documentSwitchAllowed(id))void openDoc(id).catch(error=>status(error.message,true));},
      onRevealDocument:id=>{if(librarySpace?.controller.revealDocument(activeFingerprint+'/document/'+id))setDrawers(false,false);},
      onRevealFolder:id=>{if(librarySpace?.controller.selectFolder(activeFingerprint+'/folder/'+id))setDrawers(false,false);},
      onShowInLibrary:()=>showLibraryChatPresentation(presentation,{fromUserClick:true}),
      onToggleSelect:id=>toggleLibrarySelection(id),
      onSelectAll:(ids,select)=>setLibrarySelectionBatch(ids,select),
    };
  }
  function pruneLibrarySelection(){
    if(!libraryProjection)return;
    for(const id of [...librarySelectedIds]){
      const r=libraryProjection.routes.get(activeFingerprint+'/document/'+id);
      if(!r||r.kind!=='document'||r.identityRef!==activeFingerprint)librarySelectedIds.delete(id);
    }
  }
  function renderLibrarySelectionBar(){
    if(!librarySpaceSelection||typeof PapyrusLibraryChatItems==='undefined'||typeof PapyrusLibraryChatItems.renderSelectionBar!=='function')return;
    const ids=currentLibrarySelectedIds();
    const lookups=libraryChatLiveLookups();
    const items=ids.map(id=>{
      const route=libraryProjection?.routes.get(activeFingerprint+'/document/'+id);
      const live=lookups.liveDocuments?.get(id);
      const title=live?.title||route?.meta?.title||'';
      if(!title)return null;
      return {id,title,path:live?.path||libraryPathFor(activeFingerprint+'/document/'+id)||null};
    }).filter(Boolean);
    const bar=PapyrusLibraryChatItems.renderSelectionBar({items,canShowInLibrary:Boolean(librarySpace&&libraryProjection&&items.length)},{
      document,Signal,t,
      onRemove:id=>toggleLibrarySelection(id),
      onClear:()=>clearLibrarySelection(),
      onShowSelected:()=>{
        if(!libraryWorkspaceVisible||!librarySpace||!libraryProjection)return;
        const routeIds=currentLibrarySelectedIds().map(id=>activeFingerprint+'/document/'+id).filter(id=>libraryProjection.routes.has(id));
        if(!routeIds.length)return;
        librarySpaceQuery='';++librarySpaceSearch;clearTimeout(librarySpaceSearchTimer);
        const searchInput=el('library-workspace-search');if(searchInput)searchInput.value='';
        librarySpaceMessage('');
        librarySpace.controller.setCuratedView({heading:t('library.selection.selected'),ids:routeIds});
      },
    });
    if(bar){librarySpaceSelection.replaceChildren(bar);librarySpaceSelection.hidden=false;}
    else{librarySpaceSelection.replaceChildren();librarySpaceSelection.hidden=true;}
  }
  function syncLibrarySelectionUi(){
    renderLibrarySelectionBar();
    refreshRenderedLibraryChatItems();
    if(librarySpace){
      const prefix=activeFingerprint+'/document/';
      for(const card of librarySpace.querySelectorAll('[data-library-document]')){
        const routeId=card.getAttribute('data-library-document')||'';
        if(!routeId.startsWith(prefix))continue;
        card.controller?.setSelected?.(librarySelectedIds.has(routeId.slice(prefix.length)));
      }
    }
  }
  function toggleLibrarySelection(id){
    if(!id)return false;
    if(librarySelectedIds.has(id))librarySelectedIds.delete(id);
    else librarySelectedIds.add(id);
    syncLibrarySelectionUi();
    return true;
  }
  function setLibrarySelectionBatch(ids,select){
    if(!Array.isArray(ids))return false;
    for(const id of ids){
      if(!id)continue;
      if(select)librarySelectedIds.add(id);
      else librarySelectedIds.delete(id);
    }
    syncLibrarySelectionUi();
    return true;
  }
  function clearLibrarySelection(){
    if(!librarySelectedIds.size)return false;
    librarySelectedIds.clear();
    syncLibrarySelectionUi();
    return true;
  }
  function showLibraryChatPresentation(presentation,{fromUserClick=false}={}){
    if(!libraryWorkspaceVisible||!librarySpace||!libraryProjection||!presentation||presentation.identity_ref!==activeFingerprint)return false;
    const model=PapyrusLibraryChatItems.project(presentation,{t,...libraryChatLiveLookups()});
    const docRouteIds=model.documentIds.map(id=>activeFingerprint+'/document/'+id).filter(id=>libraryProjection.routes.has(id));
    const folderRouteIds=model.folderIds.map(id=>activeFingerprint+'/folder/'+id).filter(id=>libraryProjection.routes.has(id));
    let shown=false;
    if(docRouteIds.length){
      librarySpaceQuery='';++librarySpaceSearch;clearTimeout(librarySpaceSearchTimer);
      const searchInput=el('library-workspace-search');if(searchInput)searchInput.value='';
      librarySpaceMessage('');
      shown=librarySpace.controller.setCuratedView({heading:model.heading,ids:docRouteIds});
    }else if(folderRouteIds.length===1){
      librarySpaceQuery='';++librarySpaceSearch;clearTimeout(librarySpaceSearchTimer);
      const searchInput=el('library-workspace-search');if(searchInput)searchInput.value='';
      librarySpaceMessage('');
      shown=librarySpace.controller.selectFolder(folderRouteIds[0]);
    }
    if(shown&&fromUserClick)setDrawers(false,false);
    return shown;
  }
  function libraryMarkdownOptions(div, text){
    if(!libraryWorkspaceVisible||typeof PapyrusLibraryChatItems==='undefined'||typeof PapyrusLibraryChatItems.createLinkResolver!=='function')return undefined;
    if(div&&typeof text==='string')renderedLibraryChatMessages.set(div,text);
    return {resolveInternalLink:PapyrusLibraryChatItems.createLinkResolver({...libraryChatLiveLookups(),...libraryChatCallbacks(null)})};
  }
  function renderLibraryChatItems(presentation){
    if(!presentation||typeof PapyrusLibraryChatItems==='undefined')return null;
    const model=PapyrusLibraryChatItems.project(presentation,{t,...libraryChatLiveLookups()});
    const node=PapyrusLibraryChatItems.render(model,libraryChatCallbacks(presentation));
    renderedLibraryChatPresentations.set(node,presentation);
    return node;
  }
  function refreshRenderedLibraryChatItems(){
    if(typeof chatlog==='undefined'||!chatlog||typeof PapyrusLibraryChatItems==='undefined')return;
    const lookups=libraryChatLiveLookups();
    for(const node of chatlog.querySelectorAll('[data-library-chat-items]')){
      const presentation=renderedLibraryChatPresentations.get(node);
      if(!presentation)continue;
      const model=PapyrusLibraryChatItems.project(presentation,{t,...lookups});
      PapyrusLibraryChatItems.update(node,model,libraryChatCallbacks(presentation));
    }
    if(typeof setMsgText==='function'){
      for(const msg of chatlog.querySelectorAll('.msg.assistant.md')){
        const raw=renderedLibraryChatMessages.get(msg);
        if(!raw||!raw.includes('papyrus:'))continue;
        const turnActions=[...msg.querySelectorAll(':scope > [data-turn-action]')];
        setMsgText(msg,'assistant',raw);
        for(const action of turnActions)msg.appendChild(action);
      }
    }
  }
  function currentWorkPreview(documentId,ticket){
    const routeId=activeFingerprint+'/document/'+documentId,libraryRoute=libraryProjection?.routes.get(routeId);
    const entry=workspaceState.entries.find(item=>item.documentId===documentId),metadata=workspaceMetadata.get(documentId)||{};
    const meta=libraryRoute?.meta||{...metadata,id:documentId,title:entry?.title||metadata.title||'',archived:Boolean(metadata.archived),immutable:Boolean(metadata.immutable)};
    const route=libraryRoute||{identityRef:activeFingerprint,documentId,folderId:null,active:true,kind:'document',meta};
    const busy=Boolean(documentTurn(documentId)),title=meta.title||entry?.title||t('docactions.untitled');
    const activity=workspaceData.activityBadge({activity:busy?'busy':entry?.activity||'idle',readOnly:Boolean(meta.immutable)},currentWorkLabels());
    const nameLocked=Boolean(meta.immutable||meta.waiting_drop);
    const titleNode=Signal.editableLabel({document,text:title,tagName:'h3',typography:'body',kind:'document',commitLabels:{label:t('inlineName.documentLabel'),saveLabel:t('inlineName.save'),cancelLabel:t('inlineName.cancel'),busyLabel:t('inlineName.saving'),emptyError:t('inlineName.errorEmpty'),tooLongError:t('inlineName.errorTooLong')},
      ...(nameLocked?{readOnly:true}:{onEdited:name=>libraryLive.rename('document',documentId,name,{throwOnFailure:true})}),
      tooltip:meta.waiting_drop?t('drop.waitingNameLocked'):meta.immutable?t('docactions.immutableNameLocked'):t('inlineName.editableHint')});
    const version=workspaceVersions.get(documentId)?.text||referenceVersionBadge(meta)?.text||t('version.initial');
    const supportingNodes=meta.waiting_drop
      ?[Signal.node('span',{document,text:version}),Signal.badge({document,text:t('drop.waitingBadge',{recipient:meta.waiting_drop.recipient_label||''}),variant:'caution',attributes:{'data-waiting-drop-badge':meta.waiting_drop.drop_id}})]
      :version;
    const path=libraryRoute?libraryPathFor(routeId):null;
    const preview=Signal.referencePreview({document,id:routeId,kind:'document',layout:'flow',title,titleNode,supporting:supportingNodes,...(path?{path}:{}),size:174,
      actionPlacement:'center',actionPresentation:'overlay',summaryPresentation:'overlay',archived:Boolean(meta.archived),
      preview:{state:'pending'},summary:{state:'pending',label:t('library.summaryPending'),text:null},
      ...(activity?{activity}:{}),...(workspaceState.activeDocumentId===documentId?{current:{label:t('currentWork.openNow')}}:{}),
      labels:{loadingPreview:t('library.loadingPreview'),unavailablePreview:t('library.previewUnavailable'),retry:t('library.workspaceRetry'),archived:t('search.archived'),
        openEntry:t('action.open'),reveal:t('currentWork.reveal'),close:name=>t('action.close')+': '+name,open:()=>t('action.open')},
      onRetry:async()=>{await api('/documents/'+encodeURIComponent(documentId)+'/thumbnail/retry',{method:'POST'});const source=librarySpaceSources.get(routeId);if(source)await hydrateLibraryCard(source);},
      onOpen:()=>openCurrentWork(documentId),
      actions:{onOpenEntry:()=>openCurrentWork(documentId),onReveal:libraryRoute?()=>librarySpace?.controller.revealDocument(routeId):undefined,onClose:busy?undefined:()=>closeCurrentWork(documentId)}});
    attachLibraryCardSource(routeId,route,preview,ticket);
    return preview;
  }
  function openCurrentWork(documentId){
    if(!documentSwitchAllowed(documentId))return;
    void openDoc(documentId).catch(error=>status(error.message,true));
  }
  function closeCurrentWork(documentId){
    void closeDocumentTab(documentId).catch(error=>status(error.message,true));
  }
  function librarySpacePreview(id,ticket,path=null) {
    const route=libraryProjection.routes.get(id),meta=route.meta;
    const nameLocked=Boolean(meta.immutable||meta.waiting_drop);
    const titleNode=Signal.editableLabel({document,text:meta.title||t('docactions.untitled'),tagName:'h3',typography:'body',kind:'document',commitLabels:{label:t('inlineName.documentLabel'),saveLabel:t('inlineName.save'),cancelLabel:t('inlineName.cancel'),busyLabel:t('inlineName.saving'),emptyError:t('inlineName.errorEmpty'),tooLongError:t('inlineName.errorTooLong')},
      ...(route.active&&!nameLocked?{onEdited:name=>renameLibraryTreeEntry(id,name)}:{readOnly:true}),
      tooltip:route.active&&!nameLocked?t('inlineName.editableHint'):meta.waiting_drop?t('drop.waitingNameLocked'):meta.immutable?t('docactions.immutableNameLocked'):t('inlineName.documentLabel')});
    // Issue #1735 (REQ-PAP-360): the list carries no version, so the line starts
    // from what the open document knows and shows the card's own state once read.
    const versionLine=document.createElement('span');versionLine.dataset.cardVersion='';
    versionLine.textContent=referenceVersionBadge(meta)?.text||(route.active&&typeof workspaceVersions!=='undefined'&&workspaceVersions.get(route.documentId)?.text)||'';
    const supportingNodes=meta.waiting_drop
      ?[versionLine,Signal.badge({document,text:t('drop.waitingBadge',{recipient:meta.waiting_drop.recipient_label||''}),variant:'caution',attributes:{'data-waiting-drop-badge':meta.waiting_drop.drop_id}})]
      :versionLine;
    const preview=Signal.referencePreview({document,id,kind:'document',layout:'flow',title:meta.title||t('docactions.untitled'),titleNode,supporting:supportingNodes,path:path?path+' / '+meta.title:null,size:174,
      actionPlacement:'center',actionPresentation:'overlay',summaryPresentation:'overlay',archived:meta.archived,readOnly:!route.active,selected:route.active&&typeof librarySelectedIds!=='undefined'&&librarySelectedIds.has(route.documentId),
      preview:{state:'pending'},summary:{state:'pending',label:t('library.summaryPending'),text:null},
      labels:{loadingPreview:t('library.loadingPreview'),unavailablePreview:t('library.previewUnavailable'),retry:t('library.workspaceRetry'),
        select:t('library.selection.select'),deselect:t('library.selection.deselect'),selected:t('library.selection.selected'),
        move:t('library.move'),moveToIdentity:t('library.moveToIdentity'),transfer:t('library.cardCopy'),graph:t('library.cardGraph'),archive:t('library.cardArchive'),unarchive:t('library.cardUnarchive'),delete:t('action.delete'),archived:t('search.archived'),open:()=>t('action.open')},
      onRetry:route.active?async()=>{await api('/documents/'+encodeURIComponent(route.documentId)+'/thumbnail/retry',{method:'POST'});const entry=librarySpaceSources.get(id);if(entry)await hydrateLibraryCard(entry);}:null,
      onOpen:()=>sidebarHooks.searchOpen({identityRef:route.identityRef,documentId:route.documentId}),
      actions:{...(route.active&&typeof toggleLibrarySelection==='function'?{onSelect:()=>toggleLibrarySelection(route.documentId)}:{}),onMove:workspaceData.moveDestinations(libraryProjection,id).length?()=>moveLibraryTreeEntry(id):undefined,
        onMoveToIdentity:route.active&&typeof libraryMoveTargetsExist==='function'&&libraryMoveTargetsExist()?()=>moveLibraryEntryToIdentity(id):undefined,
        onGraph:route.active?async()=>{if(await openDoc(route.documentId)!==false)await showReferenceWorkspace();}:undefined,
        onArchive:route.active?()=>librarySpaceMutation(id,r=>applyArchiveState(r.meta,true)):undefined,
        onUnarchive:route.active?()=>librarySpaceMutation(id,r=>applyArchiveState(r.meta,false)):undefined,
        onDelete:route.active&&!meta.waiting_drop?()=>librarySpaceMutation(id,r=>deleteArchivedDocument(r.meta)):undefined,
        onTransfer:route.active?()=>librarySpaceMutation(id,r=>openCopyIdentityDialog(r.documentId,r.meta),false):undefined}});
    attachLibraryCardSource(id,route,preview,ticket,versionLine);
    return preview;
  }
  // REQ-PAP-359 / DET-PAP-352: one stored-thumbnail source per stable ID,
  // shared by folder cards and My current work cards.
  function attachLibraryCardSource(id,route,preview,ticket,versionLine=null) {
    let entry=librarySpaceSources.get(id);
    if(!entry){entry={route,ticket,owner:activeFingerprint,subscribers:new Set(),timer:null,abort:null,url:null,key:null,closed:false,busy:false,value:null,generation:0};librarySpaceSources.set(id,entry);}
    let disposed=false,observer=null;
    const subscriber=value=>{
      if(disposed||entry.closed||ticket!==librarySpaceRequest)return;
      preview.controller.setPreview(value.preview);
      if(versionLine&&value.versionState)versionLine.textContent=referenceVersionBadge({version_state:value.versionState})?.text||'';
      if(JSON.stringify(value.summary)!==preview.dataset.cachedSummary){preview.controller.setSummary(value.summary);preview.dataset.cachedSummary=JSON.stringify(value.summary);}
    };
    if(entry.value)subscriber(entry.value);
    const admission=value=>{
      if(disposed||entry.closed||ticket!==librarySpaceRequest)return;
      if(value){entry.subscribers.add(subscriber);void hydrateLibraryCard(entry);}
      else {entry.subscribers.delete(subscriber);pauseLibraryCard(entry);}
    };
    // REQ-PAP-359 / DET-PAP-352: the mounted scroll viewport owns admission,
    // not constructor execution or the size of its logical collection.
    const observe=()=>{
      if(disposed||entry.closed||ticket!==librarySpaceRequest||!preview.isConnected)return;
      const root=preview.closest('.library-tree-workspace__scroll');
      if(!root)return;
      observer=new IntersectionObserver(changes=>{
        for(const change of changes)if(change.target===preview)admission(change.isIntersecting&&change.intersectionRatio>0);
      },{root});
      observer.observe(preview);
    };
    if(typeof requestAnimationFrame==='function')requestAnimationFrame(observe);
    const destroy=preview.controller.destroy;
    preview.controller.destroy=()=>{
      disposed=true;observer?.disconnect();destroy();entry.subscribers.delete(subscriber);pauseLibraryCard(entry);
    };
  }
  function pauseLibraryCard(entry) {
    if(entry.subscribers.size)return;
    clearTimeout(entry.timer);entry.timer=null;++entry.generation;entry.abort?.abort();entry.abort=null;entry.busy=false;
  }
  function decodeLibraryCardImage(url,image,signal) {
    return new Promise((resolve,reject)=>{
      const decoder=new Image();
      const finish=error=>{decoder.onload=null;decoder.onerror=null;signal.removeEventListener('abort',cancel);if(error){decoder.removeAttribute('src');reject(error);}else resolve();};
      const cancel=()=>finish(new DOMException('Preview request cancelled','AbortError'));
      decoder.onload=()=>finish(decoder.naturalWidth===image.width&&decoder.naturalHeight===image.height?null:new Error(t('library.previewUnavailable')));
      decoder.onerror=()=>finish(new Error(t('library.previewUnavailable')));
      signal.addEventListener('abort',cancel,{once:true});
      if(signal.aborted){cancel();return;}
      decoder.src=url;
    });
  }
  async function hydrateLibraryCard(entry) {
    if(entry.closed||entry.busy||!entry.subscribers.size)return;
    if(typeof document!=='undefined'&&document.hidden===true)return;
    clearTimeout(entry.timer);entry.busy=true;const abort=new AbortController(),generation=++entry.generation,language=localeStore.get(),acknowledgment=librarySummaryLanguageAcknowledged;entry.abort=abort;
    const alive=()=>!entry.closed&&entry.ticket===librarySpaceRequest&&libraryWorkspaceVisible&&entry.subscribers.size>0&&entry.abort===abort&&entry.generation===generation&&!abort.signal.aborted&&entry.owner===activeFingerprint&&localeStore.get()===language&&librarySummaryLanguageAcknowledged===acknowledgment;
    const publish=value=>{entry.value=value;for(const subscriber of entry.subscribers)subscriber(value);};
    let metadataSummary=null,metadataVersion=null,candidateURL=null;
    try{
      const value=workspaceData.cardMetadata(await api('/documents/'+encodeURIComponent(entry.route.documentId)+'/library-card',{signal:abort.signal}),entry.route,librarySummaryLabels(language));
      if(!alive())return;
      metadataSummary=value.summary;metadataVersion=value.versionState;const image=value.thumbnail;
      if(image.state==='current'){
        if(entry.key!==image.render_key||!entry.url){
          const response=await fetch(image.url,{headers:{Authorization:'Bearer '+token},signal:abort.signal,cache:'no-store'});
          if(!response.ok||response.headers.get('Content-Type')!=='image/png')throw new Error(t('library.previewUnavailable'));
          const blob=await response.blob();if(!alive())return;
          candidateURL=URL.createObjectURL(blob);await decodeLibraryCardImage(candidateURL,image,abort.signal);if(!alive())return;
          if(entry.url)URL.revokeObjectURL(entry.url);entry.url=candidateURL;candidateURL=null;entry.key=image.render_key;
        }
        publish({preview:{state:'ready',imageUrl:entry.url},summary:value.summary,versionState:value.versionState});
      }else if(typeof window!=='undefined'&&typeof window.__PAPYRUS_WEB_FETCH__==='function'){
        if(entry.url)URL.revokeObjectURL(entry.url);entry.url=null;entry.key=null;
        if(!entry.html||entry.value?.preview?.state!=='ready'){
          const html=workspaceData.previewHTML(await api('/documents/'+encodeURIComponent(entry.route.documentId)+'/library-preview',{signal:abort.signal}),entry.route);
          if(!alive())return;
          entry.html=html;
          publish({preview:{state:'ready',html},summary:value.summary,versionState:value.versionState});
        }else if(JSON.stringify(value.summary)!==JSON.stringify(entry.value?.summary)||JSON.stringify(value.versionState)!==JSON.stringify(entry.value?.versionState)){
          publish({preview:entry.value.preview,summary:value.summary,versionState:value.versionState});
        }
      }else{
        if(entry.url)URL.revokeObjectURL(entry.url);entry.url=null;entry.key=null;entry.html=null;
        // Issue #1307: the author sees a plain sentence, never the renderer's internal error.
        publish({preview:{state:image.state==='failed'?'unavailable':'pending',...(image.state==='failed'?{reason:t('library.previewFailed')}:{})},summary:value.summary,versionState:value.versionState});
      }
    }catch(error){if(alive()){
      if(entry.url)URL.revokeObjectURL(entry.url);entry.url=null;entry.key=null;entry.html=null;
      publish({preview:{state:'unavailable',reason:t('library.previewFailed')},summary:metadataSummary||{state:'unavailable',label:t('library.summaryPending'),text:null},versionState:metadataVersion});
    }}
    finally{
      if(candidateURL)URL.revokeObjectURL(candidateURL);
      const isWeb=typeof window!=='undefined'&&typeof window.__PAPYRUS_WEB_FETCH__==='function';
      const webNeedsPoll=!isWeb||entry.value?.preview?.state!=='ready'||['pending','stale'].includes(metadataSummary?.state);
      const hidden=typeof document!=='undefined'&&document.hidden===true;
      if(entry.abort===abort){if(alive()&&webNeedsPoll&&!hidden)entry.timer=setTimeout(()=>hydrateLibraryCard(entry),2000);entry.busy=false;entry.abort=null;}
    }
  }
  async function librarySpaceMutation(id,action,refresh=true) {
    const route=libraryProjection?.routes.get(id);
    if(!route?.active||route.identityRef!==activeFingerprint)return false;
    try{const applied=await action(route);if(applied!==false&&refresh){await refreshList();}return applied;}
    catch(error){if(libraryWorkspaceVisible)librarySpaceMessage(error.message,'error');else status(error.message,true);return false;}
  }
  // REQ-PAP-359 / DET-PAP-352 (issue #1729): from the press until the new
  // item is shown, the folder actions are disabled, also in the tree the
  // refresh rebuilds, and a Progress indicator names the step.
  const libraryCreatingLabel=()=>libraryCreating?t(libraryCreating==='folder'?'library.creatingFolder':'library.creatingDocument'):'';
  function setLibraryCreating(kind) {
    libraryCreating=kind;
    if(librarySpace)librarySpace.controller.setActionsDisabled(Boolean(kind));
    librarySpaceProgress(libraryCreatingLabel());
  }
  async function createLibrarySpaceItem(id,kind) {
    const route=libraryProjection?.routes.get(id),identity=activeFingerprint,entryGeneration=libraryEntryGeneration;
    const ownsView=()=>libraryWorkspaceVisible&&activeFingerprint===identity&&libraryEntryGeneration===entryGeneration;
    if(libraryCreating||!route?.active||kind==='folder'&&route.depth>=workspaceData.MAX_FOLDER_DEPTH)return;
    const name=t('docactions.untitled');
    const unavailable=()=>{librarySpaceMessage(t('library.workspaceUnavailable'),'error',refreshLibraryWorkspace);return false;};
    // REQ-PAP-359 / DET-PAP-352 (issue #1755): a folder is named first and
    // created with that name, so the name field opens at once and one save
    // replaces two. A refusal is shown in the field, which stays open.
    if(kind==='folder'){
      if(route.identityRef!==identity||!librarySpace)return;
      librarySpace.controller.nameNewFolder(id,{title:name,onCreate:async typed=>{
        const current=libraryProjection?.routes.get(id);
        if(!ownsView()||!current?.active||current.identityRef!==identity)throw new Error(t('library.failed'));
        const value=await api('/library/folders',{method:'POST',body:JSON.stringify({name:typed,parent_id:current.folderId})});
        if(!ownsView())return;
        librarySpaceQuery='';const input=el('library-workspace-search');if(input)input.value='';
        invalidateLoadedDocuments();await refreshList();
        if(!ownsView())return;
        const createdId=identity+'/folder/'+value.id,created=libraryProjection?.routes.get(createdId);
        const findParent=node=>{if(node?.scope.id===id)return node;for(const child of node?.children||[]){const found=findParent(child);if(found)return found;}return null;};
        if(!created?.active||created.identityRef!==identity||created.kind!=='folder'||!findParent(libraryProjection?.tree)?.children.some(child=>child.scope.id===createdId)
          ||!librarySpace||!librarySpace.controller.selectFolder(createdId))unavailable();
      }});
      return;
    }
    setLibraryCreating(kind);
    try{
    await librarySpaceMutation(id,async current=>{
      try{
      const value=await api('/documents',{method:'POST',body:JSON.stringify({title:name,folder_id:current.folderId})});
      if(!ownsView())return false;
      librarySpaceQuery='';const input=el('library-workspace-search');if(input)input.value='';
      invalidateLoadedDocuments();await refreshList();
      if(!ownsView())return false;
      const createdId=identity+'/document/'+value.id,created=libraryProjection?.routes.get(createdId);
      if(!created?.active||created.identityRef!==identity||created.kind!=='document'||created.folderId!==current.folderId||!librarySpace)return unavailable();
      if(!librarySpace.controller.revealDocument(createdId,{editName:true}))return unavailable();
      return true;
      }catch(error){if(ownsView())librarySpaceMessage(error.message,'error');return false;}
    },false);
    }finally{setLibraryCreating(null);}
  }

  // REQ-PAP-359 / DET-PAP-352: validated routes feed existing lifecycle APIs.
  async function renameLibraryTreeEntry(id,name){
    const route=libraryProjection?.routes.get(id);if(!libraryWorkspaceVisible||!route?.active||route.identityRef!==activeFingerprint)throw new Error(t('library.failed'));
    if(typeof name!=='string'||!name.trim())return false;
    return libraryLive.rename(route.kind,route.kind==='folder'?route.folderId:route.documentId,name,{throwOnFailure:true});
  }
  // REQ-PAP-186 / DET-PAP-168 (issue #1487): Move opens the canonical Folder
  // Picker over the active library. Eligibility comes only from
  // moveDestinations; the server stays authoritative for every placement.
  const libraryMoveRecentKey=identity=>'papyrus-library-move-recent:'+identity;
  function libraryMoveRecent(identity){
    try{const value=JSON.parse(localStorage.getItem(libraryMoveRecentKey(identity))||'[]');return Array.isArray(value)?value.filter(item=>typeof item==='string').slice(0,5):[];}catch(_){return [];}
  }
  function rememberLibraryMove(identity,scopeId){
    try{localStorage.setItem(libraryMoveRecentKey(identity),JSON.stringify([scopeId,...libraryMoveRecent(identity).filter(item=>item!==scopeId)].slice(0,5)));}catch(_){}
  }
  // REQ-PAP-392 / DET-PAP-392 (issue #1488): Move to another identity. Step one
  // lists the other identities; step two is the Folder Picker over the chosen
  // identity's library with the server's preview above it. The approved render
  // is design-system/identity-move-proposal.html.
  // The action is offered only when another established identity exists.
  const libraryMoveTargetsExist=()=>typeof identityProfiles!=='undefined'&&identityProfiles.some(profile=>!profile.active&&(profile.state||'established')==='established');
  async function moveLibraryEntryToIdentity(id){
    const route=libraryProjection?.routes.get(id),source=activeFingerprint;if(!route?.active||route.identityRef!==source)return false;
    const subject=route.kind==='folder'?{kind:'folder',id:route.folderId}:{kind:'document',id:route.documentId};
    const name=route.kind==='folder'?route.title:(route.meta?.title||t('docactions.untitled'));
    const kit=window.PapyrusSignalDialogKit.create({Signal,document,mode:'application'});
    const profiles=await refreshIdentities();
    const sourceName=identityDisplayName(profiles.find(profile=>profile.fingerprint===source)||{});
    const targets=profiles.filter(profile=>!profile.active&&(profile.state||'established')==='established');
    const operation=crypto.randomUUID();
    // The counts do not depend on the target; ask the first one for them.
    let counts=null;
    if(targets.length){try{counts=await api('/identities/'+encodeURIComponent(targets[0].fingerprint)+'/move-preview',{method:'POST',body:JSON.stringify({subject,destination_parent:null})});}catch(error){status(t('moveIdentity.failed',{message:error.message}),true);return false;}}
    let dialog=null,target=null,busy=false;
        const what=preview=>t('moveIdentity.what',{folders:t('moveIdentity.folders',{count:preview.folders}),documents:t('moveIdentity.documents',{count:preview.documents})});
    const preview=parent=>api('/identities/'+encodeURIComponent(target.fingerprint)+'/move-preview',{method:'POST',body:JSON.stringify({subject,destination_parent:parent})});
    const reasonText=refusal=>{
      const doc=refusal.document_id&&libraryProjection?.routes.get(source+'/document/'+refusal.document_id);
      const docName=doc?.meta?.title||name;
      return {document_busy:t('moveIdentity.reasonBusy',{name:docName}),delivery_pending:t('moveIdentity.reasonSending',{name:docName}),too_deep:t('moveIdentity.reasonTooDeep'),conflict:t('moveIdentity.reasonConflict',{identity:identityDisplayName(target),name:docName})}[refusal.reason]||t('moveIdentity.reasonOther');
    };
    const close=()=>{if(busy)return;if(dialog?.open)dialog.close();dialog?.remove();};
    function show(body,actions,title){
      if(dialog){dialog.close();dialog.remove();}
      dialog=Signal.dialogShell({document,titleId:'identity-move-title',
        titlebar:Signal.dialogTitlebar({document,eyebrow:route.kind==='folder'?t('moveIdentity.eyebrowFolder'):t('moveIdentity.eyebrowDocument'),title:title||t('moveIdentity.title'),titleId:'identity-move-title',
          caption:route.kind==='folder'?t('moveIdentity.captionFolder',{name,source:sourceName}):t('moveIdentity.captionDocument',{name,source:sourceName}),onClose:close,closeLabel:t('action.close')}),
        body,actions:Signal.actionGroup({document,actions}),onClose:close});
      dialog.setAttribute('data-identity-move-dialog','');
      dialog.addEventListener('cancel',event=>{if(busy)event.preventDefault();});
      const shown=dialog;shown.addEventListener('close',()=>shown.remove());
      document.body.append(dialog);dialog.showModal();
    }
    function chooseIdentity(){
      const next=Signal.button({document,text:t('moveIdentity.next'),variant:'primary',disabled:!target,onClick:()=>{void chooseFolder();}});
      const items=targets.map(profile=>({id:'identity-move-target-'+profile.fingerprint,title:identityDisplayName(profile),
        detail:Signal.fingerprint({document,value:profile.fingerprint,label:identityDisplayName(profile),full:true}),
        status:target?.fingerprint===profile.fingerprint?{text:t('moveIdentity.selected'),variant:'success'}:null,
        interactive:true,selected:target?.fingerprint===profile.fingerprint,attributes:{'data-identity-move-target':profile.fingerprint,'aria-current':target?.fingerprint===profile.fingerprint?'true':'false'},
        onClick:()=>{target=profile;chooseIdentity();}}));
      show([kit.notice({title:t('moveIdentity.continuesTitle'),detail:route.kind==='folder'&&counts?t('moveIdentity.continuesFolder',{what:what(counts),source:sourceName}):t('moveIdentity.continuesDocument',{name,source:sourceName})}),
        kit.recordSection(t('moveIdentity.choose'),items,{title:t('moveIdentity.noTargets'),supporting:t('moveIdentity.noTargetsSupporting')},{appearance:'flush',count:items.length,countLabel:t('moveIdentity.count',{count:items.length})})],
        [Signal.button({document,text:t('action.cancel'),onClick:close}),next]);
    }
    async function chooseFolder(){
      let first,listing;
      try{[first,listing]=await Promise.all([preview(null),api('/identities/'+encodeURIComponent(target.fingerprint)+'/folders')]);}
      catch(error){status(t('moveIdentity.failed',{message:error.message}),true);return;}
      const targetName=identityDisplayName(target),rootId='root',parentOf=new Map(),depthOf=folderId=>{let depth=0;for(let cursor=folderId;cursor&&cursor!==rootId;cursor=parentOf.get(cursor))depth++;return depth;};
      for(const folder of listing.folders||[])parentOf.set(folder.id,folder.parent_id||rootId);
      const folders=[{id:rootId,parentId:null,name:t('folders.root'),populated:true,eligible:first.levels<=5},...(listing.folders||[]).map(folder=>({id:folder.id,parentId:folder.parent_id||rootId,name:folder.name,populated:folder.populated===true,eligible:depthOf(folder.id)+first.levels<=5}))];
      const notes=[kit.notice({title:t('moveIdentity.movesTo',{identity:targetName}),detail:route.kind==='folder'?t('moveIdentity.movesFolder',{what:what(first)}):t('moveIdentity.movesDocument',{name})})];
      const changed=first.published+first.shared>0?Math.max(first.published,first.shared):0;
      if(changed)notes.push(kit.notice({title:t('moveIdentity.published',{count:changed}),detail:t('moveIdentity.publishedDetail',{identity:targetName,source:sourceName}),status:{text:t('moveIdentity.caution'),variant:'caution'}}));
      const missing=first.not_carried||{},items=[['file_access','moveIdentity.notCarriedFileAccess'],['sources','moveIdentity.notCarriedSources'],['upload_consents','moveIdentity.notCarriedUploads'],['exports','moveIdentity.notCarriedExports']].filter(([key])=>missing[key]).map(([key,label])=>t(label,{count:missing[key]}));
      if(items.length)notes.push(kit.notice({title:t('moveIdentity.notCarriedTitle'),detail:t('moveIdentity.notCarriedDetail',{source:sourceName,identity:targetName,items:items.join(t('moveIdentity.and'))})}));
      const refusal=document.createElement('div'),merge=document.createElement('div'),progressSlot=document.createElement('div');let move,back,picker,destination,current=null,generation=0;
      progressSlot.setAttribute('data-identity-move-progress-slot','');
      const describe=result=>{
        const blocking=(result.refusals||[]);
        refusal.replaceChildren(...(blocking.length?[kit.notice({title:t('moveIdentity.refusedTitle'),detail:blocking.map(reasonText).join(' '),status:{text:t('moveIdentity.refusedBadge'),variant:'error'},attributes:{'data-identity-move-refusal':blocking.map(r=>r.reason).join(' ')}})]:[]));
        merge.replaceChildren(...((result.merges||[]).length?[kit.notice({title:t('moveIdentity.mergeTitle'),detail:t('moveIdentity.mergeDetail',{identity:targetName,path:result.merges[0]})})]:[]));
        return !blocking.length;
      };
      describe({refusals:(first.refusals||[]).filter(r=>r.reason!=='too_deep')});
      destination=Signal.card({document,framed:false,title:t('moveIdentity.destination',{identity:targetName}),supporting:t('library.moveChoose'),attributes:{'data-identity-move-destination':''}});
      const select=async picked=>{
        current=picked;const mine=++generation;move.disabled=true;
        destination.querySelector('.card__supporting').textContent=picked?picked.path:t('library.moveChoose');
        if(!picked)return;
        try{const result=await preview(picked.id===rootId?null:picked.id);if(mine===generation)move.disabled=!describe(result);}
        catch(error){if(mine===generation)status(t('moveIdentity.failed',{message:error.message}),true);}
      };
      // Issue #1562: a move of many documents takes a while. While it runs the
      // dialog shows how many documents have moved, polled every 500 ms and
      // updated in place, and asks the person to keep Papyrus open; every
      // control that cannot act is disabled rather than silently ignored.
      const showProgress=()=>{
        const total=route.kind==='folder'?first.documents:1;
        const text=moved=>route.kind==='folder'?t('moveIdentity.progressFolder',{done:moved,total}):t('moveIdentity.progressDocument',{name});
        const options=moved=>({document,value:moved,max:total,label:text(moved),attributes:{'aria-label':text(moved),'data-identity-move-progress':String(moved)}});
        let bar=Signal.progress(options(0));
        const hint=document.createElement('p');hint.className='supporting';hint.textContent=t('moveIdentity.keepOpen');
        progressSlot.replaceChildren(bar,hint);progressSlot.scrollIntoView?.({block:'nearest'});
        let shown=0,admitted=false,finishing=false;
        // Once every document has moved the library still saves the result
        // before the answer arrives; the indicator then says so, unbounded.
        const finish=()=>{if(finishing)return;finishing=true;const next=Signal.progress({document,label:t('moveIdentity.finishing'),attributes:{'data-identity-move-progress':'saving'}});bar.replaceWith(next);bar=next;};
        const timer=setInterval(async()=>{
          if(!busy||finishing)return;
          try{const now=await api('/identities/moves/'+operation+'/progress');
            if(!busy||finishing||!Number.isFinite(now?.done))return;
            admitted=true;
            if(now.done>shown&&now.done<=total){shown=now.done;Signal.progress.update(bar,options(shown));}
            if(now.total>0&&now.done>=now.total)finish();}
          catch(_){if(busy&&admitted)finish(); /* before admission there is nothing to report; the move's own answer decides the outcome */}
        },500);
        return ()=>{clearInterval(timer);progressSlot.replaceChildren();};
      };
      const setBusy=value=>{busy=value;back.disabled=value;picker.querySelectorAll('input,button').forEach(control=>{control.disabled=value;});dialog?.querySelector('.dialog-close')?.toggleAttribute('disabled',value);};
      const commit=async()=>{
        if(!current||move.disabled||busy)return;setBusy(true);move.disabled=true;
        const stop=showProgress();
        try{
          const result=await api('/identities/'+encodeURIComponent(target.fingerprint)+'/move',{method:'POST',body:JSON.stringify({subject,destination_parent:current.id===rootId?null:current.id,operation_id:operation})});
          stop();setBusy(false);invalidateLoadedDocuments();await refreshList();done(first);void result;
        }catch(error){stop();setBusy(false);move.disabled=false;status(t('moveIdentity.failed',{message:error.message}),true);}
      };
      picker=Signal.folderPicker({document,folders,recent:[],
        labels:{search:t('library.moveFind'),searchPlaceholder:t('library.moveFindPlaceholder'),recent:t('library.moveRecent'),all:t('library.moveAllFolders'),results:t('library.moveResults'),current:t('library.moveCurrent'),expand:t('library.moveExpand'),collapse:t('library.moveCollapse'),
          noMatch:value=>t('library.moveNoMatch',{name:value}),noMatchSupporting:t('library.moveNoMatchHint'),matches:found=>t('library.moveFound',{count:found})},
        onSelect:picked=>{void select(picked);},onChoose:picked=>{void select(picked).then(commit);}});
      move=Signal.button({document,text:t('moveIdentity.move'),variant:'primary',disabled:true,attributes:{'data-identity-move-commit':''},onClick:()=>{void commit();}});
      back=Signal.button({document,text:t('moveIdentity.back'),onClick:()=>{if(!busy)chooseIdentity();}});
      show([...notes,refusal,picker,destination,merge,progressSlot],[back,move]);
      picker.controller.focusSearch();
    }
    function done(result){
      const targetName=identityDisplayName(target);
      show([kit.notice({title:t('moveIdentity.doneHeading',{name,identity:targetName}),detail:route.kind==='folder'?t('moveIdentity.doneFolder',{what:what(result),source:sourceName}):t('moveIdentity.doneDocument',{source:sourceName}),status:{text:t('moveIdentity.doneBadge'),variant:'success'},attributes:{'data-identity-move-done':''}})],
        [Signal.button({document,text:t('moveIdentity.stay'),onClick:close}),
         Signal.button({document,text:t('moveIdentity.switchTo',{identity:targetName}),variant:'primary',onClick:async()=>{await api('/identities/'+encodeURIComponent(target.fingerprint)+'/select',{method:'POST'});window.location.reload();}})],
        t('moveIdentity.doneTitle'));
    }
    if(targets.length===1)target=targets[0];
    chooseIdentity();
    return true;
  }
  // REQ-PAP-400 / DET-PAP-400 (issue #1574): before a received document is
  // imported, the author chooses its Library folder with the Move to folder
  // picker. Resolves to the chosen choice, or null when the author cancels.
  async function chooseImportFolder({name}){
    const identity=activeFingerprint;
    const payload=await api('/library/workspace?scope=active&archived=false');
    if(payload.active_identity!==identity)throw new Error(t('library.failed'));
    const folders=workspaceData.importFolderChoices(workspaceData.project(payload,{library:t('folders.root'),unnamedIdentity:t('identity.unnamed'),summaryPending:t('library.summaryPending')}));
    return new Promise(resolve=>{
      let dialog,picker,destination,save,settled=false;
      const finish=chosen=>{
        if(settled)return;settled=true;
        if(chosen)rememberLibraryMove(identity,chosen.id);
        if(dialog?.open)dialog.close();dialog?.remove();picker?.controller.destroy();
        resolve(chosen?folders.find(folder=>folder.id===chosen.id)||null:null);
      };
      picker=Signal.folderPicker({document,folders,recent:libraryMoveRecent(identity),
        labels:{search:t('library.moveFind'),searchPlaceholder:t('library.moveFindPlaceholder'),recent:t('library.moveRecent'),all:t('library.moveAllFolders'),results:t('library.moveResults'),current:t('library.moveCurrent'),expand:t('library.moveExpand'),collapse:t('library.moveCollapse'),
          noMatch:value=>t('library.moveNoMatch',{name:value}),noMatchSupporting:t('library.moveNoMatchHint'),matches:count=>t('library.moveFound',{count})},
        onSelect:selected=>{destination.querySelector('.card__supporting').textContent=selected?selected.path:t('library.moveChoose');save.disabled=!selected;},
        onChoose:selected=>finish(selected)});
      destination=Signal.card({document,framed:false,title:t('library.moveDestination'),supporting:t('library.moveChoose'),attributes:{'data-folder-save-destination':''}});
      save=Signal.button({document,text:t('library.saveHere'),variant:'primary',disabled:true,attributes:{'data-folder-save-commit':''},onClick:()=>finish(picker.controller.selected)});
      dialog=Signal.dialogShell({document,titleId:'library-save-folder-title',
        titlebar:Signal.dialogTitlebar({document,title:t('library.saveInFolder'),titleId:'library-save-folder-title',caption:t('library.saveInFolderCaption',{name}),onClose:()=>finish(null),closeLabel:t('action.close')}),
        body:[picker,destination],actions:Signal.actionGroup({document,actions:[Signal.button({document,text:t('action.cancel'),onClick:()=>finish(null)}),save]}),
        id:'library-save-folder-dialog'});
      dialog.addEventListener('close',()=>finish(null));
      document.body.append(dialog);dialog.showModal();picker.controller.focusSearch();
    });
  }
  async function moveLibraryTreeEntry(id){
    const route=libraryProjection?.routes.get(id),identity=activeFingerprint;if(!route?.active)return false;
    const projection=libraryProjection,destinations=workspaceData.moveDestinations(projection,id);
    if(!destinations.length)return false;
    const rootId=identity+'/folder/root';
    const findNode=node=>{if(!node)return null;if(node.scope.id===rootId)return node;for(const child of node.children){const found=findNode(child);if(found)return found;}return null;};
    const libraryRoot=findNode(projection.tree);if(!libraryRoot)return false;
    const eligible=new Set(destinations.map(([key])=>key));
    const currentId=identity+'/folder/'+(route.folderId&&route.kind==='document'?route.folderId:'root');
    const parentOf=new Map();
    (function index(node){for(const child of node.children){parentOf.set(child.scope.id,node.scope.id);index(child);}})(libraryRoot);
    const sourceParent=route.kind==='folder'?parentOf.get(id):currentId;
    const folders=[];
    (function collect(node,parentId){
      folders.push({id:node.scope.id,parentId,name:node.scope.id===rootId?t('folders.root'):node.scope.title,eligible:eligible.has(node.scope.id),current:node.scope.id===sourceParent,hidden:route.kind==='folder'&&node.scope.id===id});
      for(const child of node.children)collect(child,node.scope.id);
    })(libraryRoot,null);
    const name=route.kind==='folder'?route.title:route.meta?.title;
    let dialog,move,destination,picker;
    const close=()=>{if(dialog?.open)dialog.close();dialog?.remove();picker?.controller.destroy();};
    const commit=async chosen=>{
      const to=chosen&&destinations.find(([key])=>key===chosen.id)?.[1];
      close();if(!to||identity!==activeFingerprint||projection!==libraryProjection)return;
      rememberLibraryMove(identity,chosen.id);
      await librarySpaceMutation(id,async()=>{await api(route.kind==='folder'?'/library/folders/'+route.folderId:'/documents/'+route.documentId+'/folder',{
        method:route.kind==='folder'?'PATCH':'PUT',body:JSON.stringify(route.kind==='folder'?{parent_id:to.folderId}:{folder_id:to.folderId})});invalidateLoadedDocuments();return true;});
    };
    picker=Signal.folderPicker({document,folders,recent:libraryMoveRecent(identity),
      labels:{search:t('library.moveFind'),searchPlaceholder:t('library.moveFindPlaceholder'),recent:t('library.moveRecent'),all:t('library.moveAllFolders'),results:t('library.moveResults'),current:t('library.moveCurrent'),expand:t('library.moveExpand'),collapse:t('library.moveCollapse'),
        noMatch:value=>t('library.moveNoMatch',{name:value}),noMatchSupporting:t('library.moveNoMatchHint'),matches:count=>t('library.moveFound',{count})},
      onSelect:selected=>{destination.querySelector('.card__supporting').textContent=selected?selected.path:t('library.moveChoose');move.disabled=!selected;},
      onChoose:selected=>{void commit(selected);}});
    destination=Signal.card({document,framed:false,title:t('library.moveDestination'),supporting:t('library.moveChoose'),attributes:{'data-folder-move-destination':''}});
    move=Signal.button({document,text:t('library.moveHere'),variant:'primary',disabled:true,onClick:()=>{void commit(picker.controller.selected);}});
    dialog=Signal.dialogShell({document,titleId:'library-tree-move-title',
      titlebar:Signal.dialogTitlebar({document,title:t('library.moveToFolder'),titleId:'library-tree-move-title',caption:t('library.moveCaption',{name,path:picker.controller.pathFor(sourceParent)}),onClose:close,closeLabel:t('action.close')}),
      body:[picker,destination],actions:Signal.actionGroup({document,actions:[Signal.button({document,text:t('action.cancel'),onClick:close}),move]}),onClose:close});
    dialog.addEventListener('close',()=>{dialog.remove();picker.controller.destroy();});
    document.body.append(dialog);dialog.showModal();picker.controller.focusSearch();return true;
  }
  // Issue #2459 / REQ-PAP-359: resume paused polling on visibility return and
  // refresh the visible Library on system wake unless creating or inline-editing.
  function resumeLibraryWorkspaceAfterWake({ refresh = false } = {}) {
    if (!libraryWorkspaceVisible) return;
    if (typeof document !== 'undefined' && document.hidden === true) return;
    const editingInline = typeof document !== 'undefined'
      && Boolean(document.querySelector?.('[data-new-folder="true"], .editable-label--editing'));
    if (refresh && !libraryCreating && !editingInline) {
      void refreshLibraryWorkspace();
      return;
    }
    if (libraryProjection && librarySpace) scheduleLibraryFolderSummaries(librarySpaceRequest);
    for (const entry of librarySpaceSources.values()) {
      if (!entry.closed && !entry.busy && entry.subscribers.size > 0) {
        void hydrateLibraryCard(entry);
      }
    }
  }
  if (typeof document !== 'undefined' && typeof document.addEventListener === 'function') {
    document.addEventListener('visibilitychange', () => {
      if (document.hidden === true) {
        clearTimeout(librarySummaryTimer);
        return;
      }
      resumeLibraryWorkspaceAfterWake({ refresh: false });
    });
  }
  if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
    window.addEventListener('papyrus-system-wake', () => {
      resumeLibraryWorkspaceAfterWake({ refresh: true });
    });
  }
  // REQ-PAP-359 (issue #1191): the card Library is the only library.
  headerHooks.library=()=>libraryWorkspaceVisible||libraryOpening?undefined:showLibraryWorkspace().catch(error=>status(error.message,true));
