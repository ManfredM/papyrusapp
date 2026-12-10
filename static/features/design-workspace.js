  const PREVIEW_WIDTH = 216;
  const STYLE_CARD_WIDTH = 466;
  var designOpening = false;
  let designClosing = false,designClosingOwner=null;
  function designCloseOwnsTransition() {
    const owner=designClosingOwner;
    return !owner || owner.ownsView() || (!designWorkspaceView && activeFingerprint===owner.identity && conversationGeneration===owner.generation+1);
  }
  function designWorkspaceEntering() { return Boolean(designOpening || (designClosing && designCloseOwnsTransition())); }
  function setWorkspaceComposerDraft(value, placeholder, label) {
    chatinput.value=value;chatinput.placeholder=placeholder;
    chatinput.setAttribute('aria-label',label||placeholder);
    const shell=chatinput.closest('.composerbar__shell');if(shell)shell.setAttribute('aria-label',label||placeholder);
    updateChatComposer({draft:value});
  }
  let designDraftState=null,designDraftTimer=null,designChatSaved=null;
  let designDraftWrites=Promise.resolve(true);
  function initializeDesignDrafts(view) {
    if(designDraftState?.id===view.id)return;
    const drafts=view.composerDrafts||{};
    designDraftState={id:view.id,revision:drafts.revision||0,ordinary:drafts.ordinary||'',comments:drafts.comments||[],serial:0,saved:0,pending:null};
  }
  function rememberDesignDraft(value) {
    if(!designWorkspaceOpen()||!designDraftState||designDraftState.ordinary===value)return;
    designDraftState.ordinary=value;designDraftState.serial++;
    clearTimeout(designDraftTimer);
    designDraftTimer=setTimeout(()=>{if(!streaming)void persistDesignDrafts();},250);
  }
  function persistDesignDrafts() {
    clearTimeout(designDraftTimer);const state=designDraftState;if(!state)return Promise.resolve(true);
    designDraftWrites=designDraftWrites.then(async()=>{
      while(state.saved!==state.serial){
        if(!state.pending)state.pending={serial:state.serial,body:{requestId:crypto.randomUUID(),expectedDraftRevision:state.revision,ordinary:state.ordinary,comments:state.comments.map(d=>({...d}))}};
        try{const response=await api('/design-workspaces/'+state.id+'/draft-text',{method:'PATCH',body:JSON.stringify(state.pending.body)});
          if(!response.ok)throw new Error(response.error?.message||t('designWorkspace.draftSaveFailed'));
          state.revision=response.data.revision;state.saved=state.pending.serial;state.pending=null;
        }catch(error){status(error.message,true);return false;}
      }return true;
    });return designDraftWrites;
  }
  let designViewRecoveryOwner=null,designRecoveryPendingOwner=null,designLifecycleLease=null;
  function designMutationBusy() {
    return designWorkspaceEntering() || streaming || Boolean(lifecyclePending && (!designLifecycleLease || designLifecycleLease.owner.ownsView())) || Boolean(designWorkspaceView?.activeTurnId) || Boolean(designRecoveryPendingOwner?.ownsView());
  }
  async function admitDesignAction() {
    if (!designWorkspaceView || designMutationBusy()) return null;
    const owner=activeConversationBinding();
    if (designViewRecoveryOwner?.ownsView()) {
      designRecoveryPendingOwner=owner;renderDesignWorkspace(designWorkspaceView);
      if(typeof reconcileTurnComposer==='function')reconcileTurnComposer();
      try { await refreshDesignWorkspace(owner); }
      catch(error) { if(owner.ownsView())status(error.message,true);return null; }
      finally {
        if(designRecoveryPendingOwner===owner)designRecoveryPendingOwner=null;
        if(owner.ownsView()){renderDesignWorkspace(designWorkspaceView);if(typeof reconcileTurnComposer==='function')reconcileTurnComposer();}
      }
    }
    if (!owner.ownsView() || designMutationBusy()) return null;
    return {view:designWorkspaceView,owner};
  }
  function designConversationAdapter(styleId=null,previewOrigin=null,ordinaryDraft=null) {
    const binding=activeConversationBinding(),id=binding.id;let viewSettled=false,recoveryAttempted=false;
    return {id,apiBase:'/design-workspaces/'+id,
      ownsView:binding.ownsView,
      requestFields:()=>({expectedRevision:designWorkspaceView.revision,targetStyleId:styleId,previewOrigin:previewOrigin?{selectionToken:previewOrigin.selectionToken,destination:previewOrigin.destination}:null}),
      async prepare(message,selection,signal){
        if(this.ownsView())renderDesignWorkspace(designWorkspaceView);
        if(designViewRecoveryOwner?.ownsView()){recoveryAttempted=true;await refreshDesignWorkspace(binding);}
        signal?.throwIfAborted();
        if(!this.ownsView())return false;
        // REQ-PAP-314 / UT-PAP-574: consume only the clicked ordinary draft;
        // recovery cannot clear newer text typed while the common turn is busy.
        if(ordinaryDraft && designDraftState===ordinaryDraft.state && designDraftState?.serial===ordinaryDraft.serial && chatinput.value===ordinaryDraft.text){rememberDesignDraft('');setWorkspaceComposerDraft('',t('designWorkspace.prompt'));}
        if(!await persistDesignDrafts())return false;
        await conversationChoiceWrites;
        signal?.throwIfAborted();
        return this.ownsView();
      },
      async history(){return (await api('/design-workspaces/'+id+'/conversation')).history;},
      async settleView({dispatched}){viewSettled=true;if(!dispatched&&recoveryAttempted)return;await refreshDesignWorkspace(binding);},
      async refresh(){
        if(!this.ownsView())return;
        if(viewSettled)renderDesignWorkspace(designWorkspaceView);else await refreshDesignWorkspace(binding);
        if(this.ownsView())await loadHistory(id,this);
      },
      async refreshContent(){
        if(!this.ownsView())return;
        if(viewSettled)renderDesignWorkspace(designWorkspaceView);else await refreshDesignWorkspace(binding);
      },
      changedMessage:()=>t('chat.updated'),unchangedMessage:()=>t('chat.noReply'),
    };
  }
  async function startDesignConversation(view,onEntering=null) {
    clearListeningPreparation();
    if(!designChatSaved){
      designChatSaved={id:current?.id||null,draft:chatinput.value,placeholder:chatinput.placeholder,label:chatinput.getAttribute('aria-label')};
      if(current) captureConversationView({ identity: activeFingerprint, kind: 'document', id: current.id });
    }
    conversationGeneration++;resetConversationProjection();
    const owner=activeConversationBinding();onEntering?.(owner);
    const saved = DocumentWorkspace.cleanChoice(view.modelSelection);
    // Issue #1313: an unset new-document default is never stored as the Style choice.
    if (!saved && newDocumentDefault) await persistConversationChoice(newDocumentDefault, owner);
    if (!owner.ownsView()) return;
    currentModel = conversationChoice()?.model || null;
    renderChat(); syncDialogModelPicker(); renderModelReadiness(); chatSources = []; renderSources();
    setWorkspaceComposerDraft(designDraftState.ordinary,t('designWorkspace.prompt'));
    await Promise.all([loadHistory(view.id,designConversationAdapter()),refreshSources()]);
    if(!owner.ownsView())return false;
    reconcileTurnComposer();return true;
  }
  async function restoreDocumentConversation() {
    clearListeningPreparation();
    const saved=designChatSaved;designChatSaved=null;
    if(!saved)return;
    const owner=activeConversationBinding();
    helperEventsController?.abort();hideReferencePicker();hideSkillPicker();
    if(current){
      projectDocumentProfile(current.id);
      resetConversationProjection(); restoreConversationView();
      await Promise.all([loadHistory(current.id),refreshSources()]);
      if (owner.ownsView() && owner.kind === 'document') chatFollow.restore(conversationState().follow);
    }else{
      chatlog.replaceChildren();chatSources=[];renderSources();
      currentModel = newDocumentDefault ? newDocumentDefault.model : null;
      renderChat(); syncDialogModelPicker(); renderModelReadiness();
      setWorkspaceComposerDraft(saved.draft,saved.placeholder,saved.label);
    }
    if(owner.ownsView())reconcileTurnComposer();
  }
  async function sendDesignChat(message,styleId,previewOrigin,skill=null,richOptions=null) {
    if(!designWorkspaceView||designMutationBusy())return;
    if(styleId&&!styleIsAvailable(styleId))return;
    const ordinary=!styleId&&!previewOrigin;
    if(ordinary&&!selectedModelIsAvailable()){status(t('load.labelKeyMissing',{label:currentModel||''}),true);return false;}
    const ordinaryDraft=ordinary && designViewRecoveryOwner?.ownsView()?{text:chatinput.value,state:designDraftState,serial:designDraftState?.serial}:null;
    if(ordinary && !ordinaryDraft){rememberDesignDraft('');setWorkspaceComposerDraft('',t('designWorkspace.prompt'));}
    const adapter=designConversationAdapter(styleId||null,previewOrigin,ordinaryDraft);
    const result=await sendChat(message,null,skill,null,null,null,adapter,null,null,null,richOptions);
    if(ordinary&&adapter.ownsView())await persistDesignDrafts();
    if(!result?.completed||!adapter.ownsView())return false;
    return result;
  }

  let styleComment = null;
  function styleCommentAnchor(id) {
    return Array.from(designWorkspaceHost?.querySelectorAll('[data-style-comment-button]') || []).find(node=>node.getAttribute('data-style-comment-button')===id);
  }
  function rememberStyleComment(id,text) {
    if (!designDraftState) return;
    const key='style:'+id;
    const existing=designDraftState.comments.find(draft=>draft.key===key);
    if (existing?.text===text || (!existing && !text)) return;
    designDraftState.comments=designDraftState.comments.filter(draft=>draft.key!==key);
    if(text) designDraftState.comments.push({key,text,originContext:{kind:'style',styleId:id}});
    designDraftState.serial++;
    clearTimeout(designDraftTimer);
    designDraftTimer=setTimeout(()=>{void persistDesignDrafts();},300);
  }
  function closeStyleComment() {
    if (!styleComment) return;
    styleComment.panel.hidePopover();
  }
  function updateOpenStyleComment() {
    const current=styleComment;if(!current)return;
    const allowed=styleIsAvailable(current.id);
    const busy=designMutationBusy() || current.sending;
    const textValue=String(current.field?.value ?? current.field?.textContent ?? '').trim();
    window.PapyrusSignal.button.configure(current.send,{disabled:!allowed || busy || !textValue});
    current.notice.textContent=allowed ? '' : t('designWorkspace.commentNotEligible');
    current.notice.hidden=allowed;
    current.position();
  }
  function openStyleComment(id,anchor) {
    if(designWorkspaceEntering() || !styleIsAvailable(id))return;
    closeStyleComment();
    const Signal=window.PapyrusSignal;
    const style=styleById(designWorkspaceView,id);
    const value=designDraftState?.comments.find(d=>d.key==='style:'+id)?.text || '';
    const notice=Signal.node('p',{attributes:{role:'status'},text:''});notice.hidden=true;
    let richCtrl = null;
    const cancelComment = () => {
      if (styleComment) styleComment.cancelled = true;
      closeStyleComment();
    };
    const compose=Signal.commentCompose({rich:true,label:t('designWorkspace.commentField'),placeholder:t('designWorkspace.commentField'),value,cancelLabel:t('action.cancel'),
      skillPickerLabel:t('chat.skillPickerLabel'),referencePickerLabel:t('reference.pickerLabel'),
      onCancel:cancelComment,onDraftChange:text=>{rememberStyleComment(id,text);updateOpenStyleComment();},
      sendActions:[{id:'style',label:t('designWorkspace.sendComment'),onSend:async()=>{
        const current=styleComment;
        const payload = richCtrl ? richCtrl.getPayload() : { message: String(current?.field?.value || ''), skill: null, skills: [], mentions: [] };
        if(!current || current.id!==id || current.sending || !styleIsAvailable(id) || !payload.message.trim())return;
        current.sending=true;updateOpenStyleComment();rememberStyleComment(id,payload.message);
        const commentReference = {
          quote: style.label,
          style_id: id,
          style_label: style.label,
          destination: 'style',
        };
        const accepted=await sendDesignChat(payload.message,id,null,payload.skill,{
          skills: payload.skills,
          mentions: payload.mentions,
          commentReference,
        });
        current.sending=false;
        if(accepted){
          current.submitted=true;
          if(designDraftState?.comments.find(d=>d.key==='style:'+id)?.text===payload.message)rememberStyleComment(id,'');
          if(styleComment===current)closeStyleComment();
          void persistDesignDrafts();
        } else {
          updateOpenStyleComment();
        }
      }}]});
    const panel=Signal.card({titleNode:Signal.node('h3',{className:'design-style-comment__title',content:[Signal.materialIcon({symbol:'comment',size:18}),Signal.node('span',{text:t('designWorkspace.commentField')})]}),content:[compose,notice],attributes:{popover:'auto',role:'dialog','aria-label':t('designWorkspace.commentStyle',{name:style.label})}});
    panel.classList.add('design-style-comment');document.body.append(panel);
    const field=compose.querySelector('.comment-compose__input');
    const skillPicker=compose.querySelector('[data-comment-skill-picker]');
    const referencePicker=compose.querySelector('[data-comment-reference-picker]');
    const send=compose.querySelector('[data-act="send"]');
    let last=anchor.getBoundingClientRect();
    const position=()=>{
      const trigger=styleCommentAnchor(id);if(trigger)last=trigger.getBoundingClientRect();
      const card=trigger?.closest('[data-style-id]');
      const width=Math.min(360,card ? card.getBoundingClientRect().width-16 : 360,window.innerWidth-16);
      panel.style.width=Math.max(0,width)+'px';panel.style.maxHeight=Math.max(0,window.innerHeight-16)+'px';
      // DET-PAP-324: animation transforms must not feed back into settled placement.
      const box={width:panel.offsetWidth,height:panel.offsetHeight};
      panel.style.left=Math.max(8,Math.min(last.right-box.width,window.innerWidth-box.width-8))+'px';
      panel.style.top=Math.max(8,Math.min(last.top,window.innerHeight-box.height-8))+'px';
    };
    const current={id,panel,field,send,notice,position,sending:false,submitted:false,cancelled:false};styleComment=current;
    if (typeof createRichComposerController === 'function') {
      richCtrl = createRichComposerController({
        input: field,
        skillPicker,
        referencePicker,
        submitOnEnter: false,
        trackSessionSources: true,
        allowReferences: () => conversationComposerCapabilities().context && designWorkspaceOpen(),
        onInput: payload => { rememberStyleComment(id, payload.message); updateOpenStyleComment(); },
        onCancel: cancelComment,
        onSubmit: () => send.click(),
      });
    }
    const observer=new ResizeObserver(position);observer.observe(panel);
    const cleanup=()=>{
      observer.disconnect();window.removeEventListener('scroll',position,true);window.removeEventListener('resize',position);
      if (richCtrl) {
        if (!current.submitted) void richCtrl.cancelSession();
        else richCtrl.commitSession();
        richCtrl.destroy();
      }
      panel.remove();if(styleComment===current){styleComment=null;(styleCommentAnchor(id) || (typeof chatinput!=='undefined' && chatinput))?.focus({preventScroll:true});}
    };
    panel.addEventListener('toggle',event=>{if(event.newState==='closed')cleanup();});
    panel.showPopover();position();updateOpenStyleComment();
    window.addEventListener('scroll',position,true);window.addEventListener('resize',position);
    if(!window.matchMedia('(prefers-reduced-motion: reduce)').matches){
      const to=panel.getBoundingClientRect(),tokens=getComputedStyle(panel),duration=tokens.getPropertyValue('--motion-layout-duration').trim();
      panel.animate([{transformOrigin:'top left',transform:`translate(${last.left-to.left}px,${last.top-to.top}px) scale(${last.width/to.width},${last.height/to.height})`,opacity:0},{transformOrigin:'top left',transform:'none',opacity:1}],{duration:parseFloat(duration)*(duration.endsWith('ms')?1:1000),easing:tokens.getPropertyValue('--motion-enter-easing').trim()});
    }
    field.focus({preventScroll:true});
  }

  function styleCountLabel(count) {
    return t('designWorkspace.styleCount', { count });
  }

  function styleCardsWrap(available, count, spaceRelated, spaceContent, stroke) {
    if (!count) return false;
    const card = 2 * PREVIEW_WIDTH + spaceContent + 2 * (spaceRelated + stroke);
    return available < count * card + (count - 1) * spaceContent;
  }

  let designWorkspaceHost = null;
  let designWorkspaceView = null;
  let lifecyclePending = false;
  let activeSpace = 'empty';
  let applyingSpace = false;
  let spaceBeforeDesign = 'empty';
  let previewScrollers = new Set();
  const previewFrames = new Set();
  let scrollProgress = 0;
  let expandedPreview = null;
  let expandedPreviewOverlay = null;
  let expandedComment = { open: false, text: '', styleId: null };
  let sampleMarkup = '<header><small>THE PAPYRUS FIELD JOURNAL</small><h1>Ideas worth<br>giving shape to.</h1><p>The same content. A distinct visual language.</p></header><section class="sample-card"><small>FIELD NOTE · 04</small><h2>A little room to grow</h2><p>A reusable card brings a title, a short explanation and supporting information together.</p><footer>Montreux · September 2026</footer></section><aside><strong>A useful distinction</strong><p>A clear hierarchy lets the idea lead.</p></aside><section class="sample-card"><small>LOOKING AHEAD</small><h2>From observation to action</h2><p>A representative example includes short notes and longer passages, so spacing and typography can be compared together.</p><p>Start with the questions that matter. Gather the supporting details, give them room to breathe, and finish with a clear next step.</p></section><section class="sample-card"><small>SUMMARY</small><h2>The next chapter</h2><p>What we learned: clear hierarchy, consistent spacing and thoughtful contrast help every reader find their way.</p><footer>End of the shared example</footer></section>';
  const styleCssByKey = new Map();
  const sampleHtmlByKey = new Map();
  const compiledSpecimens=new Map(),lastSpecimens=new Map(),specimenFailures=new Map();
  function compiledKey(view,style){return sampleKey(view,style)+'/'+style.revision;}
  function compiledFor(style){return compiledSpecimens.get(compiledKey(designWorkspaceView,style)) || lastSpecimens.get(designWorkspaceView.id+'/'+style.id);}
  async function ensureCompiledSpecimen(view,style){
    if(!style.effectiveSample)return;
    const key=compiledKey(view,style);if(compiledSpecimens.has(key))return;
    try{
      const result=await api('/design-workspaces/'+view.id+'/styles/'+style.id+'/specimen?expectedStyleRevision='+style.revision);
      const data=result.data;
      if(!result.ok||data.styleId!==style.id||data.styleRevision!==style.revision||data.sampleId!==style.effectiveSample.id||data.sampleRevision!==style.effectiveSample.revision)throw new Error(t('designWorkspace.previewUnavailable'));
      compiledSpecimens.set(key,data);lastSpecimens.set(view.id+'/'+style.id,data);specimenFailures.delete(key);
      styleCssByKey.set(view.id+'/'+style.id+'/'+style.revision,data.css);sampleHtmlByKey.set(sampleKey(view,style),data.html);
    }catch(error){specimenFailures.set(key,error.message||t('designWorkspace.previewUnavailable'));}
  }
  function sampleKey(view,style){return view.id+'/'+style.id+'/'+style.effectiveSample?.id+'/'+style.effectiveSample?.revision;}
  function sampleMarkupFor(style){return sampleHtmlByKey.get(sampleKey(designWorkspaceView,style)) ?? sampleMarkup;}
  function sampleBody(html) {
    if (!html) return '';
    const body = String(html).match(/<body[^>]*>([\s\S]*)<\/body>/i);
    return (body ? body[1] : html).trim();
  }

  async function ensureSampleMarkup(view) {
    const fromJournal = sampleBody(view && view.defaultSampleHtml);
    if (view && typeof view.defaultSampleHtml === 'string') {
      sampleMarkup = fromJournal;
      return;
    }
    if (typeof fetch !== 'function') return;
    try {
      const html = await fetch('/design-workspace-sample.html').then(response => response.ok ? response.text() : '');
      const body = sampleBody(html);
      if (body) sampleMarkup = body;
    } catch (_error) { /* keep the fallback specimen */ }
  }

  async function ensurePreviewAssets(view) {
    await ensureSampleMarkup(view);
    await Promise.all((view.styles || []).map(style=>ensureCompiledSpecimen(view,style)));
  }

  function documentOwnedHidden() {
    return {
      share: { visible: false, disabled: true },
      history: { visible: false },
      versionBadge: null,
      documentIdentityVisible: false,
      actions: {
        email: { visible: false },
        download: { visible: false },
        print: { visible: false },
        clone: { visible: false },
        createVersion: { visible: false },
      },
    };
  }

  function setActiveSpace(space) {
    applyingSpace = true;
    activeSpace = space;
    if (typeof documentSwitcher !== 'undefined' && documentSwitcher) {
      documentSwitcher.hidden = space === 'design'
        || (typeof workspaceState !== 'undefined' && workspaceState.entries.length === 0);
    }
    const backdrop = document.getElementById('backdrop');
    if (backdrop) backdrop.hidden = true;
    if (typeof updateHeader === 'function') {
      if (space === 'design') {
        updateHeader({
          title: t('designWorkspace.title'),
          designSelect: {
            ...(typeof current !== 'undefined' && current && current.design
              ? { value: current.design } : {}),
            enabled: false,
          },
          designs: { visible: true, enabled: !designOpening&&!designClosing, current: true },
          ...documentOwnedHidden(),
        });
      } else if (space === 'document' && typeof current !== 'undefined' && current) {
        updateHeader({
          title: current.title || '',
          documentIdentityVisible: true,
          designSelect: { value: current.design, enabled: !designClosing && (typeof streaming === 'undefined' || !streaming) },
          designs: { visible: true, enabled: !designOpening&&!designClosing, current: false },
        });
        if (typeof setDocEnabled === 'function') setDocEnabled(!designClosing);
      } else {
        updateHeader({
          title: '',
          designSelect: { enabled: false },
          designs: { visible: true, enabled: !designOpening&&!designClosing, current: false },
          ...documentOwnedHidden(),
        });
      }
    }
    document.body.classList.toggle('design-workspace-open', space === 'design');
    applyingSpace = false;
  }

  function setWorkspaceChrome(open) {
    if (open) {
      spaceBeforeDesign = (typeof current !== 'undefined' && current && current.id)
        ? 'document' : 'empty';
      setActiveSpace('design');
      return;
    }
    setActiveSpace(spaceBeforeDesign === 'document' && typeof current !== 'undefined' && current
      ? 'document' : 'empty');
  }

  function previewAppearance() {
    return effectiveMode();
  }

  function refreshDesignAppearance() {
    if (designWorkspaceView && designWorkspaceOpen()) renderDesignWorkspace(designWorkspaceView);
  }

  function miniatureCss(style) {
    return styleCssByKey.get(designWorkspaceView.id + '/' + style.id + '/' + style.revision) || '';
  }

  // REQ-PAP-319: the parent owns synchronization; frame content grants no authority.
  function receivePreviewScroll(event) {
    const data = event.data;
    if (!data || data.type !== 'style-preview-scroll' || !Number.isFinite(data.progress)
      || data.progress < 0 || data.progress > 1) return;
    const frame = Array.from(previewFrames).find(item => item.isConnected !== false && item.contentWindow === event.source);
    if (!frame || Math.abs(scrollProgress - data.progress) < 0.000001) return;
    scrollProgress = data.progress;
    applyPreviewProgress(frame);
  }

  // REQ-PAP-319 / DET-PAP-314: only the current expanded document may dismiss its panel.
  function receivePreviewDismiss(event) {
    if (!expandedPreview || !designWorkspaceOpen()) return;
    const frame = expandedPreview.panel.querySelector('iframe');
    if (!frame || event.source !== frame.contentWindow || event.data?.type !== 'style-preview-dismiss'
      || !frame.previewNonce || event.data.nonce !== frame.previewNonce) return;
    closeExpandedPreview({dismissComment:true});
  }

  function styleCommentScripts(nonce) {
    const base = typeof location === 'undefined' ? '' : location.origin;
    const script = code => '<script nonce="' + nonce + '">' + code + '</script>';
    const adapter = window.PapyrusStylePreviewHost.commentAdapterSource({nonce,labels:{
      style:t('designWorkspace.onlyForThisStyle'),all:t('designWorkspace.forAllStyles'),
    }});
    return '<script nonce="' + nonce + '" src="' + base + '/signal-components.js"></script>'
      + '<script nonce="' + nonce + '" src="' + base + '/action-tooltip.js"></script>'
      + '<script nonce="' + nonce + '" src="' + base + '/comment-scope.js"></script>'
      + script('window.PapyrusCommentOptions={enabled:false,externalSelection:true};') + script(themedCommentHelper({reviewMode:false})) + script(adapter);
  }

  function styleSelectionScripts(nonce){const base=typeof location==='undefined'?'':location.origin;return '<script nonce="'+nonce+'" src="'+base+'/comment-scope.js"></script><script nonce="'+nonce+'" src="'+base+'/style-selection-observer.js"></script>';}

  function updateStyleCommentMode() {
    // REQ-PAP-380 (issue #1482): Style has no inline editor, so Editing is hidden.
    if (designWorkspaceView && typeof updateEditingControl === 'function') updateEditingControl();
    if (designWorkspaceView && typeof updateChat === 'function') updateChat({comments:{enabled:true,checked:commentsAreEnabled(),title:t(commentsAreEnabled()?'review.turnCommentsOff':'review.turnCommentsOn')}});
    if (!expandedPreview) return;
    const frame = expandedPreview.panel.querySelector('iframe');
    if (!frame || !frame.contentWindow) return;
    const enabled = commentsAreEnabled() && styleIsAvailable(expandedPreview.styleId) && Boolean(frame.previewRegistration && frame.previewReady) && !streaming && !designWorkspaceView.activeTurnId;
    if (!enabled && expandedPreviewOverlay) {
      void expandedPreviewOverlay.close({ detach: true });
      expandedPreviewOverlay = null;
      frame.contentWindow.postMessage({ type: 'papyrus-comment-close' }, '*');
    }
    frame.contentWindow.postMessage({type:'papyrus-comments-enabled',enabled}, '*');
    frame.contentWindow.postMessage({type:'papyrus-composer-enabled',enabled}, '*');
    frame.contentWindow.postMessage({type:'style-comment-mode',enabled,
      reason: enabled ? '' : t(styleIsAvailable(expandedPreview.styleId) ? 'review.commentsOff' : 'designWorkspace.commentNotEligible')}, '*');
  }

  async function receiveStyleComment(event) {
    if (!expandedPreview || !designWorkspaceOpen()) return;
    const frame = expandedPreview.panel.querySelector('iframe');
    if (!frame || event.source !== frame.contentWindow) return;
    const data = event.data || {};
    if (data.type === 'papyrus-comment-cancel') {
      expandedComment.open = false;
      if (expandedPreviewOverlay) {
        await expandedPreviewOverlay.close({ detach: true });
        expandedPreviewOverlay = null;
      }
      return;
    }
    if (!frame.previewNonce || data.nonce !== frame.previewNonce) return;
    if (data.type === 'style-comment-rect') {
      if (expandedPreviewOverlay && data.rect) expandedPreviewOverlay.updatePosition(data.rect);
      return;
    }
    if (data.type === 'style-comment-open') {
      if (typeof data.target !== 'string' || data.target.length > 65536) return;
      if (!commentsAreEnabled() || !styleIsAvailable(expandedPreview.styleId)
        || !frame.previewRegistration || !frame.previewReady || streaming || designWorkspaceView.activeTurnId) {
        frame.contentWindow.postMessage({ type: 'papyrus-comment-close' }, '*');
        return;
      }
      if (expandedPreviewOverlay) {
        await expandedPreviewOverlay.close({ detach: true });
        expandedPreviewOverlay = null;
      }
      const registration = frame.previewRegistration;
      const styleId = expandedPreview.styleId;
      const style = styleById(designWorkspaceView, styleId);
      const notice = window.PapyrusSignal.node('p', { attributes: { role: 'status' }, text: '' });
      notice.hidden = true;
      expandedPreviewOverlay = createFloatingCommentOverlay({
        rich: true,
        actionVariant: 'toolbar',
        ariaLabel: t('review.commentPill'),
        label: t('review.commentBoxPlaceholder'),
        placeholder: t('review.commentBoxPlaceholder'),
        cancelLabel: t('action.cancel'),
        skillPickerLabel: t('chat.skillPickerLabel'),
        referencePickerLabel: t('reference.pickerLabel'),
        extraContent: [notice],
        rect: data.rect,
        getAnchorRect: r => {
          const box = frame.getBoundingClientRect();
          return {
            left: box.left + (r?.left || 0),
            top: box.top + (r?.top || 0),
            right: box.left + (r?.right || 0),
            bottom: box.top + (r?.bottom || 0),
          };
        },
        isDisabled: () => !commentsAreEnabled() || !styleIsAvailable(styleId) || streaming || Boolean(designWorkspaceView?.activeTurnId),
        allowReferences: () => conversationComposerCapabilities().context && designWorkspaceOpen(),
        sendActions: [
          {
            id: 'style',
            label: data.labels?.style || t('designWorkspace.onlyForThisStyle'),
            symbol: 'check',
            attributes: { 'data-destination': 'style' },
          },
          {
            id: 'all',
            label: data.labels?.all || t('designWorkspace.forAllStyles'),
            symbol: 'check',
            attributes: { 'data-destination': 'all' },
          },
        ],
        onDraftChange: text => {
          expandedComment = { open: true, text, target: data.target, styleId };
        },
        onCancel: () => {
          expandedComment = { open: false, text: '', styleId: null };
          expandedPreviewOverlay = null;
          if (expandedPreview?.panel.querySelector('iframe') === frame && frame.contentWindow) {
            frame.contentWindow.postMessage({ type: 'papyrus-comment-close' }, '*');
          }
        },
        onSubmit: async (payload, actionId) => {
          const destination = ['style', 'all'].includes(actionId) ? actionId : 'style';
          if (!commentsAreEnabled() || !styleIsAvailable(styleId)
            || !frame.previewRegistration || !frame.previewReady || streaming || designWorkspaceView?.activeTurnId) {
            return false;
          }
          notice.textContent = '';
          notice.hidden = true;
          try {
            const selected = await api('/design-workspaces/' + designWorkspaceView.id + '/preview-selections', {
              method: 'POST',
              body: JSON.stringify({
                requestId: crypto.randomUUID(),
                evidence: { ...data.evidence, previewId: registration.previewId, frameGeneration: registration.frameGeneration },
              }),
            });
            if (!selected.ok) throw new Error(selected.error?.message || t('designWorkspace.commentEditingUnavailable'));
            if (expandedPreview?.panel.querySelector('iframe') !== frame) return true;
            const quote = data.quote || data.evidence?.quotedText || style?.label || '';
            const commentReference = {
              quote: String(quote).slice(0, 240),
              style_id: styleId,
              style_label: style?.label || null,
              destination,
            };
            const ok = await sendDesignChat(
              payload.message,
              null,
              { kind: 'preview-comment', selectionToken: selected.data.selectionToken, destination },
              payload.skill,
              { skills: payload.skills, mentions: payload.mentions, commentReference },
            );
            if (!ok) {
              notice.textContent = t('designWorkspace.commentEditingUnavailable');
              notice.hidden = false;
              return false;
            }
            expandedComment = { open: false, text: '', styleId: null };
            expandedPreviewOverlay = null;
            frame.contentWindow?.postMessage({ type: 'papyrus-comment-close' }, '*');
            return true;
          } catch (error) {
            notice.textContent = error.message || t('designWorkspace.commentEditingUnavailable');
            notice.hidden = false;
            status(error.message, true);
            return false;
          }
        },
      });
      return;
    }
    if (!['style-comment-draft','style-comment-submit'].includes(data.type)
      || typeof data.text !== 'string' || typeof data.target !== 'string'
      || data.text.length > 65536 || data.target.length > 65536) return;
    if (data.type === 'style-comment-draft') {
      expandedComment = {open:true,text:data.text,target:data.target,styleId:expandedPreview.styleId};
      return;
    }
    if (!commentsAreEnabled() || !styleIsAvailable(expandedPreview.styleId)
      || !['style','all'].includes(data.destination) || !data.text.trim()) return;
    if (!frame.previewRegistration || !frame.previewReady || streaming || designWorkspaceView.activeTurnId) return;
    const registration=frame.previewRegistration,styleId=expandedPreview.styleId;
    const notifyResult=(ok,message)=>{
      if(expandedPreview?.panel.querySelector('iframe')===frame && frame.contentWindow)
        frame.contentWindow.postMessage({type:'style-comment-result',ok,message},'*');
    };
    try {
      const selected=await api('/design-workspaces/'+designWorkspaceView.id+'/preview-selections',{method:'POST',body:JSON.stringify({requestId:crypto.randomUUID(),evidence:{...data.evidence,previewId:registration.previewId,frameGeneration:registration.frameGeneration}})});
      if (!selected.ok) throw new Error(selected.error?.message || t('designWorkspace.commentEditingUnavailable'));
      if (expandedPreview?.panel.querySelector('iframe') !== frame) return;
      const ok=await sendDesignChat(data.text,null,{kind:'preview-comment',selectionToken:selected.data.selectionToken,destination:data.destination});
      if(ok && expandedComment.styleId===styleId && expandedComment.text===data.text)expandedComment={open:false,text:'',styleId:null};
      notifyResult(Boolean(ok),ok?'':t('designWorkspace.commentEditingUnavailable'));
    } catch(error) {if(expandedPreview?.panel.querySelector('iframe')===frame)status(error.message,true);notifyResult(false,error.message);}

  }

  async function setStyleCommentsEnabled(enabled) {
    if (designClosing || !designWorkspaceView) return;
    try {
      const body = await api('/design-workspaces/' + designWorkspaceView.id + '/preferences', {
        method:'PATCH', body:JSON.stringify({requestId:crypto.randomUUID(),
          expectedWorkspaceRevision:designWorkspaceView.revision,commentsEnabled:enabled}),
      });
      if (!body || !body.ok) throw new Error((body && body.error && body.error.message) || t('designWorkspace.openFailed'));
      designWorkspaceView = body.data;
      renderDesignWorkspace(body.data);
    } catch(error) { status(error.message, true); }
  }

  function previewDocument(css, html, nonce, comments = false, appearance = 'light', registeredHtml = null, scripts = []) {
    // REQ-PAP-322 / DET-PAP-317: opaque browser canvas precedes unchanged authored CSS.
    const canvasAppearance = appearance === 'dark' ? 'dark' : 'light';
    const bridge = `(()=>{let progress=0;
      Promise.resolve(window.PapyrusStyleSpecimenRun?.()).then(()=>parent.postMessage({type:'style-preview-ready',nonce:${JSON.stringify(nonce)},ok:true},'*')).catch(()=>parent.postMessage({type:'style-preview-ready',nonce:${JSON.stringify(nonce)},ok:false},'*'));
      function apply(){scrollTo(0,progress*Math.max(0,document.documentElement.scrollHeight-innerHeight));}
      addEventListener('message',e=>{if(e.source!==parent||e.data?.type!=='style-preview-progress'||!Number.isFinite(e.data.progress))return;progress=Math.max(0,Math.min(1,e.data.progress));apply();});
      addEventListener('scroll',()=>{const range=Math.max(0,document.documentElement.scrollHeight-innerHeight);if(!range||Math.abs(scrollY-progress*range)<=1)return;progress=Math.max(0,Math.min(1,scrollY/range));parent.postMessage({type:'style-preview-scroll',progress},'*');});
      ${comments ? `addEventListener('keydown',e=>{if(e.key!=='Escape'||e.defaultPrevented)return;e.preventDefault();parent.postMessage({type:'style-preview-dismiss',nonce:${JSON.stringify(nonce)}},'*');});` : ''}
      addEventListener('resize',apply);new ResizeObserver(apply).observe(document.body);
    })();`;
    const policy='<meta http-equiv="Content-Security-Policy" content="default-src \'none\'; connect-src \'none\'; frame-src \'none\'; form-action \'none\'; base-uri \'none\'; style-src data: \'unsafe-inline\'; font-src data:; img-src data:; script-src \'nonce-'+nonce+'\';">';
    let source;
    if(registeredHtml){
      source=registeredHtml.replace(/<meta http-equiv="Content-Security-Policy"[^>]*>/,policy).replace(/<script(?=[ >])/g,'<script nonce="'+nonce+'"');
      source=source.replace('</body>',(comments?styleSelectionScripts(nonce):'')+'<script nonce="'+nonce+'">'+bridge+'</script></body>');
    }else{
      const base=typeof location==='undefined'?'':location.origin;
      const payload=JSON.stringify(scripts).replace(/</g,'\\u003c');
      source='<!doctype html><html data-papyrus-appearance="'+canvasAppearance+'"><head><meta charset="utf-8">'+policy
        +'<style>html{color-scheme:only '+canvasAppearance+';background-color:Canvas;color:CanvasText}</style>'
        +'<link rel="stylesheet" href="data:text/css,'+encodeURIComponent(css)+'"></head><body data-papyrus-body>'+html
        +'<script type="application/json" id="style-specimen-scripts">'+payload+'</script>'
        +'<script nonce="'+nonce+'" src="'+base+'/style-specimen-state.js"></script><script nonce="'+nonce+'" src="'+base+'/style-specimen-runtime.js"></script>'
        +(comments?styleSelectionScripts(nonce):'')+'<script nonce="'+nonce+'">'+bridge+'</script></body></html>';
    }
    return window.PapyrusStylePreviewHost.wrap({html:source,nonce,appearance:canvasAppearance,expanded:comments,origin:typeof location==='undefined'?'':location.origin,chrome:comments?styleCommentScripts(nonce):''});
  }

  function receivePreviewReady(event){
    const frame=Array.from(previewFrames).find(f=>f.isConnected!==false&&f.contentWindow===event.source);
    if(!frame||event.data?.type!=='style-preview-ready'||event.data.nonce!==frame.previewNonce)return;
    frame.previewReady=Boolean(frame.previewRegistration)&&event.data.ok!==false;
    postPreviewProgress(frame);updateStyleCommentMode();
    if(expandedPreview?.panel.contains(frame)&&expandedPreview.panel.contains(document.activeElement))frame.focus();
  }

  function postPreviewProgress(frame) {
    frame.contentWindow?.postMessage({type: 'style-preview-progress', progress: scrollProgress}, '*');
  }

  // REQ-PAP-319 / DET-PAP-314: never echo a delayed position into the gesture source.
  function applyPreviewProgress(source = null) {
    for (const frame of previewFrames) {
      if (frame.isConnected === false) { previewFrames.delete(frame); continue; }
      if (frame !== source) postPreviewProgress(frame);
    }
    for (const view of previewScrollers) {
      if (view.isConnected === false) {
        previewScrollers.delete(view);
        continue;
      }
      const range = Math.max(0, (Number(view.scrollHeight) || 0) - (Number(view.clientHeight) || 0));
      if (view !== source) view.scrollTop = scrollProgress * range;
    }
  }

  function registerPreviewScroll(view) {
    if (!view) return;
    previewScrollers.add(view);
    view.addEventListener('scroll', () => {
      const range = Math.max(0, (Number(view.scrollHeight) || 0) - (Number(view.clientHeight) || 0));
      if (!range) return;
      const expected = scrollProgress * range;
      if (Math.abs((Number(view.scrollTop) || 0) - expected) <= 1) return;
      scrollProgress = Math.max(0, Math.min(1, (Number(view.scrollTop) || 0) / range));
      applyPreviewProgress(view);
    });
    if (typeof requestAnimationFrame === 'function') requestAnimationFrame(applyPreviewProgress);
    else applyPreviewProgress();
  }

  function commentsAreEnabled() {
    return !designWorkspaceView || designWorkspaceView.commentsEnabled !== false;
  }

  function styleIsAvailable(styleId) {
    return Boolean(designWorkspaceView?.styles?.some(style=>style.id===styleId));
  }

  function closeExpandedPreview(options = {}) {
    if (expandedPreviewOverlay) {
      void expandedPreviewOverlay.close({ detach: Boolean(options.dismissComment) });
      expandedPreviewOverlay = null;
    }
    if (!expandedPreview) return;
    const { panel, anchor, pendingView, styleId } = expandedPreview;
    expandedPreview = null;
    if (options.dismissComment) expandedComment.open = false;
    if (panel && typeof panel.remove === 'function') panel.remove();
    if (pendingView) renderDesignWorkspace(pendingView);
    const card = pendingView && Array.from(designWorkspaceHost.querySelectorAll('[data-style-id]')).find(node => node.getAttribute('data-style-id') === styleId);
    const focusTarget = card ? (card.querySelector('.preview-surface') || card) : anchor;
    if (focusTarget && typeof focusTarget.focus === 'function') {
      try { focusTarget.focus({ preventScroll: true }); } catch (_error) { focusTarget.focus(); }
    }
    applyPreviewProgress();
  }

  function layoutExpandedPreview() {
    if (!expandedPreview || !window.innerHeight) return;
    const board=designWorkspaceHost.querySelector('.design-workspace__board');if(!board)return;
    const rect=board.getBoundingClientRect(),margin=parseFloat(getComputedStyle(board).getPropertyValue('--space-content')) || 16;
    const panel=expandedPreview.panel;
    panel.style.top=(Math.max(0,-rect.top)+margin)+'px';panel.style.bottom='auto';
    panel.style.height=Math.max(0,Math.min(rect.bottom,window.innerHeight)-Math.max(0,rect.top)-2*margin)+'px';
  }

  function expandPreview(style, appearance, anchor) {
    closeExpandedPreview();
    const Signal = window.PapyrusSignal;
    if (!designWorkspaceHost || !style || !Signal) return;
    const board = designWorkspaceHost.querySelector('.design-workspace__board');
    if (!board) return;
    const appearanceLabel = appearance ? t('appearance.' + appearance) : '';
    const close = Signal.iconButton({
      symbol: 'close',
      variant: 'quiet',
      label: t('designWorkspace.closePreview'),
      onClick() { closeExpandedPreview({ dismissComment: true }); },
    });
    const heading = Signal.node('h2', {
      text: appearance ? style.label + ' · ' + appearanceLabel : style.label,
    });
    const toolbarActions = [close];
    const toolbar = Signal.node('div', {
      className: 'design-workspace__expanded-heading',
      content: Signal.pageHeader({heading,actions:Signal.actionGroup({actions:toolbarActions})}),
    });
    const specimen = renderSpecimen(style, appearance, true);
    const scroll = Signal.scrollRegion({
      content: specimen,
      className: 'design-workspace__expanded-scroll',
      attributes: { 'data-expanded-scroll': '' },
    });
    const panel = Signal.floatingPanel({
      role: 'region',
      className: 'design-workspace__expanded',
      content: [toolbar, scroll],
      attributes: {
        'aria-label': t('designWorkspace.expandedPreview', { name: style.label }),
        'data-expanded-style': style.id,
        'data-expanded-appearance': appearance || 'default',
      },
    });
    panel.addEventListener('keydown', event => {
      if (event.key !== 'Escape' || event.defaultPrevented) return;
      event.preventDefault();closeExpandedPreview({dismissComment:true});
    });
    board.append(panel);
    expandedPreview = { panel, styleId: style.id, revision: style.revision, sample: sampleMarkupFor(style), appearance, renderedAppearance:appearance || previewAppearance(), anchor, sampleIdentity:JSON.stringify(style.effectiveSample) };


    layoutExpandedPreview();
    void registerExpandedFrame(style,appearance,specimen.querySelector('iframe'));
    if (typeof close.focus === 'function') close.focus();
  }

  async function registerExpandedFrame(style,appearance,frame,reuse=false) {
    if (!frame || !designWorkspaceView || !style.effectiveSample) return;
    frame.previewReady=false;
    const w=designWorkspaceView.id;
    try {
      const result=await api('/design-workspaces/'+w+'/previews',{method:'POST',body:JSON.stringify({requestId:crypto.randomUUID(),styleId:style.id,itemId:null,expectedStyleRevision:style.revision,expectedSampleRevision:style.effectiveSample.revision,appearance:appearance || previewAppearance(style),viewport:{width:Math.max(1,Math.round(frame.clientWidth)),height:Math.max(1,Math.round(frame.clientHeight))}})});
      if (!result.ok) throw new Error(result.error?.message || t('designWorkspace.previewUnavailable'));
      if (expandedPreview?.panel.querySelector('iframe') !== frame || designWorkspaceView?.id!==w) return;
      frame.previewRegistration=result.data.preview;
      if(reuse){frame.previewReady=true;updateStyleCommentMode();return;}
      frame.previewReady=false;frame.previewNonce=crypto.randomUUID();
      frame.srcdoc=previewDocument('', '',frame.previewNonce,true,appearance || previewAppearance(style),result.data.html);
    } catch(error){if(expandedPreview?.panel.querySelector('iframe')===frame)status(error.message,true);}
  }

  function restoreExpandedPreview() {
    if (!expandedPreview || !designWorkspaceView) return;
    const { styleId, appearance } = expandedPreview;
    const style = styleById(designWorkspaceView, styleId);
    if (style && (appearance || previewAppearance()) === expandedPreview.renderedAppearance && style.revision === expandedPreview.revision && sampleMarkupFor(style) === expandedPreview.sample && JSON.stringify(style.effectiveSample)===expandedPreview.sampleIdentity) {
      designWorkspaceHost.querySelector('.design-workspace__board').append(expandedPreview.panel);
      updateStyleCommentMode();
      updateOpenStyleComment();
      return;
    }
    expandedPreview = null;
    if (!style) return;
    const label = t('designWorkspace.expandPreview', {
      name: style.label,
      appearance: appearance ? t('appearance.' + appearance) : style.label,
    });
    const surfaces = designWorkspaceHost.querySelectorAll('.preview-surface');
    let anchor = null;
    surfaces.forEach(surface => {
      if (!anchor && surface.getAttribute('aria-label') === label) anchor = surface;
    });
    expandPreview(style, appearance, anchor);
  }

  function renderSpecimen(style, appearance, expanded) {
    const Signal = window.PapyrusSignal;
    const specimen = Signal.node('div', {
      className: expanded ? 'design-workspace__specimen design-workspace__specimen--expanded' : 'design-workspace__specimen',
      attributes: appearance
        ? { 'data-appearance': appearance, 'aria-hidden': expanded ? 'false' : 'true' }
        : { 'aria-hidden': expanded ? 'false' : 'true' },
    });
    if (appearance === 'dark' || appearance === 'light') {
      specimen.style.colorScheme = appearance === 'dark' ? 'only dark' : 'only light';
    }
    const frame = document.createElement('iframe');
    frame.className = 'design-workspace__document';
    frame.setAttribute('sandbox', 'allow-scripts');
    frame.setAttribute('title', style.label + (appearance ? ' · ' + t('appearance.' + appearance) : ''));
    frame.setAttribute('tabindex', expanded ? '0' : '-1');
    frame.style.colorScheme = 'only ' + (appearance || previewAppearance(style));
    frame.previewNonce = crypto.randomUUID();
    const compiled=compiledFor(style);
    const html=compiled?.html ?? (style.effectiveSample?'':sampleMarkupFor(style));
    frame.srcdoc = previewDocument(compiled?.css ?? miniatureCss(style), html, frame.previewNonce, expanded, appearance || previewAppearance(style),null,compiled?.scripts||[]);
    frame.addEventListener('load', () => { frame.previewReady=false;postPreviewProgress(frame); updateStyleCommentMode(); if (expanded && expandedPreview && expandedPreview.panel.contains(document.activeElement)) frame.focus(); });
    previewFrames.add(frame);
    specimen.append(frame);
    return specimen;
  }

  function designWorkspaceOpen() {
    return Boolean(designWorkspaceHost && !designWorkspaceHost.hidden);
  }

  const styleLabelCollator = new Intl.Collator('en', {
    usage: 'sort',
    sensitivity: 'base',
    numeric: true,
  });

  function styleIdentity(style) {
    return String(style?.id ?? style?.name ?? '');
  }

  function compareStyleLabels(left, right) {
    const labelOrder = styleLabelCollator.compare(String(left?.label ?? ''), String(right?.label ?? ''));
    return labelOrder || styleIdentity(left).localeCompare(styleIdentity(right), 'en');
  }

  function orderedStyles(styles) {
    return [...(styles || [])].sort(compareStyleLabels);
  }

  function editableDesign(design) {
    return String(design?.name ?? '').startsWith('style-');
  }

  function designSelectOptions(designs, retainedSelection=null) {
    const byName=new Map((designs||[]).map(design=>[String(design?.name||''),design]));
    const explicitAliases=new Map();
    const candidates=[];
    for(const design of designs||[]){
      const owner=String(design?.aliasFor||'');
      if(owner&&owner!==design.name&&byName.has(owner)){
        if(!explicitAliases.has(owner))explicitAliases.set(owner,[]);
        explicitAliases.get(owner).push(design);
      }else candidates.push(design);
    }
    const groups = new Map();
    for (const design of orderedStyles(candidates)) {
      const label = String(design?.label ?? '');
      if (!groups.has(label)) groups.set(label, []);
      groups.get(label).push(design);
    }
    const visible = [], hidden = [];
    for (const entries of groups.values()) {
      entries.sort((left, right) => Number(editableDesign(right)) - Number(editableDesign(left))
        || styleIdentity(left).localeCompare(styleIdentity(right), 'en'));
      const [preferred, ...labelAliases] = entries;
      const aliases=[...labelAliases,...entries.flatMap(entry=>explicitAliases.get(String(entry.name))||[])];
      const listed = entries.every(design => design.listed !== false);
      const preferredOption = {
        value: preferred.name,
        label: preferred.label,
        title: preferred.description,
        aliases: aliases.map(design => design.name),
        hidden: !listed,
      };
      (listed ? visible : hidden).push(preferredOption);
      hidden.push(...aliases.map(design => ({
        value: design.name,
        label: design.label,
        title: design.description,
        hidden: true,
        aliasFor: preferred.name,
      })));
    }
    const options=[...visible, ...hidden];
    const retainedValue=String(retainedSelection?.value||'');
    const retainedLabel=String(retainedSelection?.label||'');
    const retainedPresent=options.some(option=>option.value===retainedValue||(option.aliases||[]).includes(retainedValue));
    if(retainedValue&&retainedLabel&&!retainedPresent)options.push({value:retainedValue,label:retainedLabel,title:'',hidden:true,aliases:[]});
    return options;
  }

  function currentDesignSelection() {
    const select=document.getElementById('design');
    const selected=select&&[...select.options].find(option=>option.value===select.value);
    return {value:(typeof current!=='undefined'&&current&&current.design)||select?.value||'',label:selected?.textContent||''};
  }

  function styleById(view, id) {
    return (view.styles || []).find(style => style.id === id);
  }

  async function setStylePickerListed(styleId, listed) {
    const admission=await admitDesignAction();
    if(!admission)throw new Error(t('designWorkspace.pickerUpdateFailed'));
    const {view,owner}=admission;
    if(!owner.ownsView() || designMutationBusy())throw new Error(t('designWorkspace.pickerUpdateFailed'));
    const response=await api('/design-workspaces/'+view.id+'/preferences',{method:'PATCH',body:JSON.stringify({
      requestId:crypto.randomUUID(),expectedWorkspaceRevision:view.revision,pickerVisibility:{styleId,listed},
    })});
    if(!owner.ownsView())return;
    if(!response.ok)throw new Error(response.error?.message||t('designWorkspace.pickerUpdateFailed'));
    designWorkspaceView=response.data;
    renderDesignWorkspace(response.data);
    const retained=currentDesignSelection();const catalogue=await api('/designs');
    if(owner.ownsView())updateHeader({designSelect:{options:designSelectOptions(catalogue,retained)}});
  }

  async function setDefaultStyle(styleId) {
    const admission=await admitDesignAction();
    if(!admission)throw new Error(t('designWorkspace.defaultUpdateFailed'));
    const {view,owner}=admission;
    if(!owner.ownsView() || designMutationBusy())throw new Error(t('designWorkspace.defaultUpdateFailed'));
    const response=await api('/design-workspaces/'+view.id+'/preferences',{method:'PATCH',body:JSON.stringify({
      requestId:crypto.randomUUID(),expectedWorkspaceRevision:view.revision,defaultStyleId:styleId,
    })});
    if(!owner.ownsView())return;
    if(!response.ok)throw new Error(response.error?.message||t('designWorkspace.defaultUpdateFailed'));
    designWorkspaceView=response.data;
    renderDesignWorkspace(response.data);
    const retained=currentDesignSelection();const catalogue=await api('/designs');
    if(owner.ownsView())updateHeader({designSelect:{options:designSelectOptions(catalogue,retained)}});
  }

  async function renameWorkspaceStyle(styleId, label) {
    const admission=await admitDesignAction();
    if(!admission)throw new Error(t('designWorkspace.renameFailed'));
    const {view,owner}=admission;
    if(!owner.ownsView() || designMutationBusy())throw new Error(t('designWorkspace.renameFailed'));
    const response=await api('/design-workspaces/'+view.id+'/styles/'+styleId,{method:'PATCH',body:JSON.stringify({
      requestId:crypto.randomUUID(),expectedWorkspaceRevision:view.revision,label,
    })});
    if(!owner.ownsView())return;
    if(!response.ok)throw new Error(response.error?.message||t('designWorkspace.renameFailed'));
    designWorkspaceView=response.data;
    renderDesignWorkspace(response.data);
  }

  async function deleteWorkspaceStyle(style) {
    const admission=await admitDesignAction();
    if(!admission || admission.view.styles.length<=1)return false;
    const {view,owner}=admission;
    return runStyleLifecycle(view,'deleteFailed',async()=>{
      const confirmed=typeof appConfirm==='function'
        ? await appConfirm(t('designWorkspace.deleteDetail'),t('confirm.yesDelete'),t('confirm.noKeep'),'danger-primary',false,t('designWorkspace.deleteTitle',{name:style.label}))
        : false;
      if(!confirmed || !owner.ownsView())return false;
      const token=await api('/design-workspaces/'+view.id+'/confirmations',{method:'POST',body:JSON.stringify({
        requestId:crypto.randomUUID(),expectedWorkspaceRevision:view.revision,action:'deleteStyle:'+style.id,
      })});
      if(!token?.ok)throw new Error(token?.error?.message||t('designWorkspace.deleteFailed'));
      if(!owner.ownsView())return false;
      const deleted=await api('/design-workspaces/'+view.id+'/styles/'+style.id,{method:'DELETE',body:JSON.stringify({
        requestId:crypto.randomUUID(),expectedWorkspaceRevision:token.workspaceRevision,confirmationId:token.data.confirmationId,
      })});
      if(!deleted?.ok)throw new Error(deleted?.error?.message||t('designWorkspace.deleteFailed'));
      return true;
    },owner);
  }

  function styleVersionStatus(style) {
    const baseText=style.baseVersion==null
      ?t('designWorkspace.newStyle')
      :style.dirty
        ?t('designWorkspace.modifiedFrom',{version:style.baseVersion})
        :t('designWorkspace.version',{version:style.baseVersion});
    const baseVariant=style.dirty?'caution':'outline';
    return style.pickerListed===false
      ?{text:t('designWorkspace.versionInactive',{status:baseText}),variant:'info'}
      :{text:baseText,variant:baseVariant};
  }

  function renderStyleItem(style, busy) {
    const Signal=window.PapyrusSignal;
    const titleOptions={text:style.label,typography:'lead',tagName:'h3',readOnly:busy,
      tooltip:busy?null:t('inlineName.editableHint'),attributes:{'data-style-name':style.id}};
    if(!busy){
      titleOptions.maxLength=240;
      titleOptions.validate=name=>Array.from(name).length>120?t('inlineName.errorTooLong'):null;
      titleOptions.commitLabels={busyLabel:t('inlineName.saving'),label:t('designWorkspace.styleName'),saveLabel:t('inlineName.save'),cancelLabel:t('inlineName.cancel'),emptyError:t('inlineName.errorEmpty'),tooLongError:t('inlineName.errorTooLong')};
      titleOptions.onEdited=label=>renameWorkspaceStyle(style.id,label);
    }
    const title=Signal.editableLabel(titleOptions);
    const previews=Signal.node('div',{className:'design-workspace__previews',content:['light','dark'].map(appearance=>Signal.node('div',{
      className:'design-workspace__appearance',content:[Signal.node('p',{className:'eyebrow',text:t('appearance.'+appearance)}),
        Signal.previewSurface({label:t('designWorkspace.expandPreview',{name:style.label,appearance:t('appearance.'+appearance)}),content:renderSpecimen(style,appearance),onActivate:event=>expandPreview(style,appearance,event.currentTarget)})]}))});
    const isDefault=style.isDefault===true;
    const listed=style.pickerListed!==false;
    const versionStatus=styleVersionStatus(style);
    const supporting=Signal.node('span',{className:'design-workspace__style-status',content:[
      Signal.badge({...versionStatus,attributes:{'data-style-version-badge':style.id}}),
      ...(isDefault?[Signal.badge({text:t('designWorkspace.defaultStyle'),variant:'success',attributes:{'data-style-default-badge':style.id}})]:[]),
      ...(specimenFailures.has(compiledKey(designWorkspaceView,style))?[Signal.badge({text:t('designWorkspace.previewUnavailable'),variant:'caution',tooltip:specimenFailures.get(compiledKey(designWorkspaceView,style))})]:[]),
    ]});
    const menu=Signal.actionMenu({disabled:busy,label:t('designWorkspace.styleActions',{name:style.label}),triggerAttributes:{'data-style-actions-button':style.id},items:[
      {id:'picker',symbol:'toggle_on',label:t(listed?'designWorkspace.hideFromPicker':'designWorkspace.showInPicker'),disabled:busy||isDefault,
        attributes:{'data-style-picker-command':style.id},onClick:()=>setStylePickerListed(style.id,!listed).catch(error=>status(error.message||t('designWorkspace.pickerUpdateFailed'),true))},
      {id:'default',symbol:'new_releases',label:t('designWorkspace.useAsDefault'),disabled:busy||isDefault||style.defaultEligible!==true,
        title:style.defaultEligible===true?null:t('designWorkspace.defaultRequiresSave'),attributes:{'data-style-default-command':style.id},
        onClick:()=>setDefaultStyle(style.id).catch(error=>status(error.message||t('designWorkspace.defaultUpdateFailed'),true))},
      {id:'delete',symbol:'delete',label:t('designWorkspace.deleteStyle',{name:style.label}),variant:'danger',disabled:busy||isDefault||designWorkspaceView.styles.length<=1,
        attributes:{'data-style-delete-command':style.id},onClick:()=>deleteWorkspaceStyle(style)},
    ]});
    const content=Signal.node('div',{className:'design-workspace__card-content',content:previews});
    const card=Signal.card({titleNode:title,
      supporting,
      content,contextActions:Signal.actionGroup({actions:[
        Signal.iconButton({symbol:'comment',variant:'quiet',disabled:designOpening,label:t('designWorkspace.commentStyle',{name:style.label}),attributes:{'data-style-comment-button':style.id},onClick:event=>openStyleComment(style.id,event.currentTarget)}),
        menu,
      ]}),attributes:{'data-style-id':style.id}});
    return Signal.node('div',{className:'design-workspace__item',content:card});
  }

  // REQ-PAP-333 / DET-PAP-328: the existing owner and lifecycle callbacks
  // occupy the canonical global Header, sharing its brand and system controls.
  function designHeaderProjection() {
    const view=designWorkspaceView,Signal=window.PapyrusSignal;
    if(!view)return {};
    const dirtyCount=view.changedStyleIds.length,busy=designMutationBusy();
    const history=PapyrusHistoryControls.presentation(view.history,t);
    const actions=['undo','redo'].map(direction=>Signal.iconButton({symbol:direction,variant:'quiet',tooltip:true,label:history[direction].label,disabled:busy||history[direction].disabled,attributes:{id:'design-workspace-'+direction},onClick:()=>reverseWorkspaceHistory(direction)}));
    // REQ-PAP-367 (issue #1191): no Close; the rail leaves through the same close.
    // REQ-PAP-367 / DET-PAP-362 (issue #1409): Cancel and Checkmark Icon Buttons keep the title row on one line.
    actions.push(Signal.iconButton({symbol:'close',variant:'quiet',tooltip:true,label:t('designWorkspace.discardAll'),attributes:{id:'design-workspace-discard'},disabled:busy||!view.dirty,onClick:()=>discardAllStyles()}),Signal.iconButton({symbol:'check',variant:'primary',tooltip:true,label:t('designWorkspace.saveAll'),attributes:{id:'design-workspace-save'},disabled:busy||!view.dirty,onClick:()=>saveAllStyles()}));
    return {
      title:'',documentIdentityVisible:false,versionBadge:null,exportBadge:null,
      workspaceIdentity:Signal.actionGroup({actions:[
        Signal.editableLabel({tagName:'h1',text:t('rail.style'),readOnly:true,typography:'lead',attributes:{id:'design-workspace-title'}}),
        ...(dirtyCount?[Signal.badge({text:t('designWorkspace.modifiedCount',{count:dirtyCount}),variant:'caution'})]:[]),
      ]}),
      viewActions:Signal.actionGroup({actions}),tools:null,
      designSelect:{...headerModel.designSelect,visible:false,enabled:false},designs:{visible:false},history:{visible:false},actions:{},
      share:{visible:false},people:{visible:false},peers:{visible:false},outgoingQueue:{visible:false},
      sharing:{newCount:0,attentionCount:0},providerKeys:{visible:false},plugins:{visible:false},firstOpen:{visible:false},language:{visible:false},mode:{visible:false},dropHint:false,
      settings:headerModel.settings,
      chatToggle:{...headerModel.chatToggle,visible:true,label:t('header.chatToggle'),compactOnly:false},
    };
  }

  function renderDesignWorkspace(view) {
    if(designWorkspaceView?.id===view.id&&view.revision<designWorkspaceView.revision)return;
    initializeDesignDrafts(view);designWorkspaceView=view;
    const Signal=window.PapyrusSignal;if(!designWorkspaceHost)return;
    const busy=designMutationBusy();
    const board=Signal.node('div',{className:'design-workspace__board',content:orderedStyles(view.styles).map(style=>renderStyleItem(style,busy))});
    const mount=document.getElementById('design-workspace-heading');mount.replaceChildren();mount.hidden=true;
    designWorkspaceHost.replaceChildren(board);designWorkspaceHost.hidden=false;setWorkspaceChrome(true);
    renderHeader();
    restoreExpandedPreview();updateOpenStyleComment();updateStyleCommentMode();
  }
  async function reverseWorkspaceHistory(direction) {
    const admission=await admitDesignAction();if(!admission)return;
    const {view,owner}=admission;
    return runStyleLifecycle(view,'refreshFailed',async()=>{
      const response=await api('/design-workspaces/'+view.id+'/history',{method:'POST',body:JSON.stringify({requestId:crypto.randomUUID(),expectedWorkspaceRevision:view.revision,direction})});
      if(!response.ok)throw new Error(response.error?.message||t('designWorkspace.refreshFailed'));return true;
    },owner);
  }

  async function openDesignWorkspace() {
    if (typeof settleInlineEdits === 'function' && !await settleInlineEdits()) return;
    if(typeof libraryWorkspaceVisible!=='undefined'&&libraryWorkspaceVisible)hideLibraryWorkspace();
    // REQ-PAP-314 / UT-PAP-574: startup restores the owner before user navigation.
    if (typeof workspaceStartupReady !== 'undefined' && !workspaceStartupReady) return;
    if (typeof documentPresentationPending !== 'undefined' && documentPresentationPending) return;
    if (designOpening || designClosing || designWorkspaceOpen()) return;
    if(speechOwnsActiveDocument()){status(t('workspace.speechLocked'),true);return;}
    if ((typeof streaming !== 'undefined' && streaming) || (typeof helpersWorking !== 'undefined' && helpersWorking)) return;
    if (!designWorkspaceHost) designWorkspaceHost = document.getElementById('design-workspace');
    if (!designWorkspaceHost) throw new Error(t('designWorkspace.openFailed'));
    const previousOwner=activeConversationBinding();
    let enteredOwner=null,restoredOwner=null,entryAdmitted=false;
    const prior = typeof chatComposerData === 'undefined' ? {disabled:false,submissionBlocked:false,busy:false} : {
      disabled:chatComposerData.disabled,submissionBlocked:chatComposerData.submissionBlocked,busy:chatComposerData.busy,
    };
    designOpening = true;
    if (typeof updateChatComposer === 'function') updateChatComposer({disabled:true,submissionBlocked:true,busy:false});
    try {
      const body = await api('/design-workspaces', {
        method: 'POST',
        body: JSON.stringify({ requestId: crypto.randomUUID() }),
      });
      if(!previousOwner.ownsView())return;
      if (!body || !body.ok) throw new Error((body && body.error && body.error.message) || t('designWorkspace.openFailed'));
      await ensurePreviewAssets(body.data);
      if(!previousOwner.ownsView())return;
      designWorkspaceHost.inert=true;
      renderDesignWorkspace(body.data);
      entryAdmitted=await startDesignConversation(body.data,binding=>{enteredOwner=binding;});
    } catch(error) {
      if(!(enteredOwner||previousOwner).ownsView())return;
      if(enteredOwner?.ownsView()&&designWorkspaceOpen()){
        try{await hideDesignWorkspace(binding=>{restoredOwner=binding;});}
        catch(restorationError){if(!restoredOwner?.ownsView())return;throw restorationError;}
        if(!restoredOwner?.ownsView())return;
      }
      throw error;
    } finally {
      designOpening = false;
      // REQ-PAP-333 / UT-PAP-593: admitted entry releases its retained host;
      // a stale restoration cannot unlock or project another owner's state.
      if(enteredOwner?.ownsView()){
        const pending=designClosing||lifecyclePending;
        if(entryAdmitted&&!pending)designWorkspaceHost.inert=false;
        renderDesignWorkspace(designWorkspaceView);
        if(typeof updateChatComposer==='function')updateChatComposer({disabled:pending,submissionBlocked:pending,busy:Boolean(designWorkspaceView.activeTurnId)});
        if(typeof reconcileTurnComposer==='function')reconcileTurnComposer();
      }else if((restoredOwner||previousOwner).ownsView()){
        if(typeof updateChatComposer==='function')updateChatComposer(prior);
        // Issue #1313: restoration ran while entry was still pending; give Designs back.
        if(!designClosing&&typeof updateHeader==='function')updateHeader({designs:{visible:true,current:false,
          enabled:typeof designWorkspaceNavigationReady!=='function'||designWorkspaceNavigationReady()}});
      }
    }
  }

  async function hideDesignWorkspace(onRestoring=null) {
    closeStyleComment();
    designDraftState=null;clearTimeout(designDraftTimer);
    closeExpandedPreview();
    if (designWorkspaceHost) designWorkspaceHost.hidden = true;
    const headerMount = document.getElementById('design-workspace-heading');
    if (headerMount) headerMount.hidden = true;
    const viewport = document.querySelector('.document-viewport');
    if (viewport) viewport.hidden = false;
    designWorkspaceView = null;
    conversationGeneration++;
    setWorkspaceChrome(false);
    // REQ-PAP-333 / UT-PAP-593: capture the intended document owner at the
    // actual synchronous transition, before conversation restoration awaits.
    const restoredOwner=activeConversationBinding();onRestoring?.(restoredOwner);
    await restoreDocumentConversation();
    if(!restoredOwner.ownsView())return;
    if (typeof current !== 'undefined' && current && typeof refreshDocumentVersion === 'function') await refreshDocumentVersion(restoredOwner);
    if (restoredOwner.ownsView() && typeof updateChatComposer === 'function' && typeof current !== 'undefined' && current) {
      updateChatComposer({ disabled: false });
    }
  }

  async function closeDesignWorkspace() {
    // REQ-PAP-333 / DET-PAP-328: serialize exit before its first asynchronous boundary.
    const admission=await admitDesignAction();if(!admission)return;
    const {view,owner}=admission;
    if(!owner.ownsView() || designMutationBusy())return;
    if(speechOwnsActiveDocument()){status(t('workspace.speechLocked'),true);return;}
    const workspaceId=view.id;
    if (designWorkspaceView.dirty) {status(t('designWorkspace.closeDirty'),true);return;}
    designClosing=true;designClosingOwner=owner;const lease=setLifecyclePending(true,owner);let restoredOwner=null;
    setActiveSpace(activeSpace);
    if(typeof updateChatComposer==='function')updateChatComposer({disabled:true,submissionBlocked:true});
    try {
      if(!await persistDesignDrafts() || !owner.ownsView())return;
      const closed=await api('/design-workspaces/'+workspaceId+'/close',{
        method:'POST',body:JSON.stringify({requestId:crypto.randomUUID(),expectedWorkspaceRevision:designWorkspaceView.revision}),
      });
      if(!owner.ownsView())return;
      if(closed?.ok!==true){
        status(closed?.error?.code==='DEPENDENCY_CONFLICT'?t('designWorkspace.closeDirty'):(closed?.error?.message || t('designWorkspace.closeFailed')),true);
        return;
      }
      if(owner.ownsView())await hideDesignWorkspace(binding=>{restoredOwner=binding;});
    }catch(error){if(owner.ownsView() || restoredOwner?.ownsView())status(error.message || t('designWorkspace.closeFailed'),true);}
    finally {
      if(designClosingOwner===owner){designClosing=false;designClosingOwner=null;}
      finishDesignLifecycle(lease);
      if(owner.ownsView() || restoredOwner?.ownsView()){
      setActiveSpace(activeSpace);
      if(typeof updateChatComposer==='function')updateChatComposer({disabled:false,
        submissionBlocked:false,
        busy:designWorkspaceOpen() && Boolean(designWorkspaceView?.activeTurnId)});
      }
    }
  }

  async function saveAllStyles() {
    const admission=await admitDesignAction();if(!admission)return;
    const {view,owner}=admission;
    return runStyleLifecycle(view, 'saveFailed', async () => {
      const body = await api('/design-workspaces/' + view.id + '/save', {
        method: 'POST',
        body: JSON.stringify({
          requestId: crypto.randomUUID(),
          expectedWorkspaceRevision: view.revision,
          expectedCatalogueRevision: view.catalogueRevision,
          expectedPublishedVersions: view.publishedVersions,
        }),
    });
    if(!owner.ownsView())return;
    if (!body || !body.ok) {
      status((body && body.error && body.error.message) || t('designWorkspace.saveFailed'), true);
      return;
    }
    return true;
    },owner);
  }

  async function discardAllStyles() {
    const admission=await admitDesignAction();if(!admission)return;
    const {view,owner}=admission;
    return runStyleLifecycle(view, 'discardFailed', async () => {
      const confirmed = typeof appConfirm === 'function'
        ? await appConfirm(
            t('confirm.cannotUndo'),
            t('designWorkspace.discardAll'),
            t('designWorkspace.keepChanges'),
            'danger-primary',
            false,
            t('designWorkspace.discardTitle'),
          )
        : false;
      if (!confirmed || !owner.ownsView()) return;
      const token = await api('/design-workspaces/' + view.id + '/confirmations', {
        method: 'POST',
        body: JSON.stringify({
          requestId: crypto.randomUUID(),
          expectedWorkspaceRevision: view.revision,
          // REQ-PAP-330 / ST-PAP-269: confirmation targets the whole workspace.
          action: 'discard',
        }),
    });
    if(!owner.ownsView())return;
    if (!token || !token.ok) {
      status((token && token.error && token.error.message) || t('designWorkspace.discardFailed'), true);
      return;
    }
    if(!owner.ownsView())return;
    const discarded = await api('/design-workspaces/' + view.id + '/discard', {
      method: 'POST',
      body: JSON.stringify({
        requestId: crypto.randomUUID(),
        expectedWorkspaceRevision: token.workspaceRevision,
        confirmationId: token.data.confirmationId,
      }),
    });
    if(!owner.ownsView())return;
    if (!discarded || !discarded.ok) {
      status((discarded && discarded.error && discarded.error.message) || t('designWorkspace.discardFailed'), true);
      return;
    }
    return true;
    },owner);
  }


  function setLifecyclePending(value,owner=activeConversationBinding()) {
    lifecyclePending=value;
    designLifecycleLease=value?{owner}:null;
    if (!designWorkspaceHost || !owner.ownsView()) return designLifecycleLease;
    designWorkspaceHost.inert=designOpening||designClosing;
    if(typeof reconcileTurnComposer==='function')reconcileTurnComposer();
    if (!value && designWorkspaceOpen()) { renderDesignWorkspace(designWorkspaceView); return null; }
    if(designWorkspaceOpen())renderHeader();
    return designLifecycleLease;
  }
  function finishDesignLifecycle(lease) {
    if(designLifecycleLease!==lease)return;
    designLifecycleLease=null;lifecyclePending=false;
    if(designWorkspaceHost && lease.owner.ownsView() && designWorkspaceOpen()){
      // REQ-PAP-333 / UT-PAP-593: only this current lease releases its host.
      designWorkspaceHost.inert=designOpening||designClosing;
      renderDesignWorkspace(designWorkspaceView);
      if(typeof reconcileTurnComposer==='function')reconcileTurnComposer();
    }
  }

  async function runStyleLifecycle(view, failureKey, write, owner=activeConversationBinding()) {
    if(!owner.ownsView() || designMutationBusy() || designWorkspaceView!==view)return;
    const lease=setLifecyclePending(true,owner);
    try {
      const acknowledged = await write();
      if (!acknowledged || !owner.ownsView()) return;
      try {
        await refreshDesignWorkspace(owner);
        if(typeof updateHeader==='function'){
          const retained=currentDesignSelection();const catalogue=await api('/designs');
          if(owner.ownsView())updateHeader({designSelect:{options:designSelectOptions(catalogue,retained)}});
        }
      }
      catch (_) { if(owner.ownsView())status(t('designWorkspace.refreshFailed'), true); }
    } catch (error) {
      if(owner.ownsView())status(t('designWorkspace.' + failureKey), true);
    } finally {
      finishDesignLifecycle(lease);
    }
  }

  async function refreshDesignWorkspace(owner=activeConversationBinding()) {
    if (!designWorkspaceView || !owner.ownsView()) return false;
    // REQ-PAP-314 / UT-PAP-574: failure leaves an owner-scoped recovery
    // obligation. A partial terminal result cannot become view authority.
    designViewRecoveryOwner=owner;
    let latest;
    do {
      latest=await api(owner.apiBase);
      if(!owner.ownsView())return false;
      if(!latest?.ok || latest.data?.id!==owner.id || latest.data.revision<designWorkspaceView.revision)
        throw new Error(latest?.error?.message || t('designWorkspace.refreshFailed'));
      // Stream closure and server owner release are separate boundaries.
      // Await real release without a turn/read ceiling or stale write replay.
      if(latest.data.activeTurnId)await new Promise(resolve=>setTimeout(resolve,50));
    }while(latest.data.activeTurnId && owner.ownsView());
    if(!owner.ownsView())return false;
    await ensurePreviewAssets(latest.data);
    if(!owner.ownsView())return false;
    designViewRecoveryOwner=null;
    renderDesignWorkspace(latest.data);
    return true;
  }

  if (typeof updateHeader === 'function') {
    const applyHeader = updateHeader;
    updateHeader = function projectActiveSpaceHeader(patch) {
      if (activeSpace === 'design' && !applyingSpace) {
        const next = { ...patch };
        delete next.title;
        delete next.versionBadge;
        delete next.documentIdentityVisible;
        if (next.history) next.history = { ...next.history, visible: false };
        if (next.share) next.share = { ...next.share, visible: false, disabled: true };
        if (next.actions) {
          next.actions = {
            ...next.actions,
            email: { ...(next.actions.email || {}), visible: false },
            download: { ...(next.actions.download || {}), visible: false },
            print: { ...(next.actions.print || {}), visible: false },
            clone: { ...(next.actions.clone || {}), visible: false },
            createVersion: { ...(next.actions.createVersion || {}), visible: false },
          };
        }
        if (next.designSelect) {
          next.designSelect = {
            ...next.designSelect,
            value: (typeof current !== 'undefined' && current && current.design) || next.designSelect.value,
            enabled: false,
          };
        }
        if (!Object.keys(next).length) return;
        return applyHeader(next);
      }
      return applyHeader(patch);
    };
  }

  // REQ-PAP-367 (issue #1191): the rail's Style entry.
  headerHooks.designs = () => {
    if (designWorkspaceOpen()) return;
    const hasDocument = typeof current !== 'undefined' && current && current.id && current.design;
    const sources = hasDocument ? [current.design] : [];
    return openDesignWorkspace(sources).catch(error => {
      status(error.message || t('designWorkspace.openFailed'), true);
    });
  };

  if (typeof window.addEventListener === 'function') {
    window.addEventListener('resize', applyPreviewProgress);
    window.addEventListener('resize', layoutExpandedPreview);
    window.addEventListener('scroll', layoutExpandedPreview, true);
    window.addEventListener('message', receivePreviewReady);
    window.addEventListener('message', receivePreviewScroll);
    window.addEventListener('message', receivePreviewDismiss);
    window.addEventListener('message', receiveStyleComment);
  }

  window.PapyrusDesignWorkspace = {
    isEntering: designWorkspaceEntering,
    setCommentsEnabled: setStyleCommentsEnabled,
    commentsEnabled: commentsAreEnabled,
    styleCountLabel,
    styleCardsWrap,
    refreshAppearance: refreshDesignAppearance,
    cardWidth: STYLE_CARD_WIDTH,
    previewWidth: PREVIEW_WIDTH,
    renderDesignWorkspace,
    designSelectOptions,
    styleVersionStatus,
    openDesignWorkspace,
    closeDesignWorkspace,
    isOpen: designWorkspaceOpen,
    applyPreviewProgress,
    registerPreviewScroll,
    previewScrollProgress() { return scrollProgress; },
  };

  designWorkspaceHost = document.getElementById('design-workspace');
