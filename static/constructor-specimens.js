// GENERATED from design-system/constructor-specimens.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
// Canonical constructor-specimen mounting (issue #469): renders every
// [data-signal-component] host and the Card variation grid from the shipped
// Signal constructors. Loaded by the design-system gallery and by /design;
// hosts a page does not carry are skipped.
(function mountSignalConstructors() {
  var Signal = window.PapyrusSignal;
  var iconGallery = document.getElementById('material-icon-gallery');
  if (iconGallery) {
    var tileVariant = iconGallery.getAttribute('data-icon-gallery-variant') === 'tile';
    iconGallery.textContent = '';
    Signal.materialIconSymbols.forEach(function (symbol) {
      var name = Signal.node(tileVariant ? 'code' : 'b', {
        className: tileVariant ? 'use-tok' : null,
        text: symbol
      });
      iconGallery.appendChild(Signal.node('div', {
        className: tileVariant ? 'tile' : 'icon-cell',
        content: [
          Signal.materialIcon({ symbol: symbol, size: 26 }),
          name,
          Signal.node('span', { text: symbol.replace(/_/g, ' ') })
        ]
      }));
    });
  }
  function labelledVariants(items, options) {
    var captionBelow = Boolean(options && options.captionBelow);
    return Signal.node('div', {
      className: captionBelow
        ? 'constructor-variant-list constructor-variant-list--caption-below'
        : 'constructor-variant-list',
      content: items.map(function (item) {
        var label = Signal.node('span', { className: 'constructor-variant__label', text: item.label });
        return Signal.node('div', {
          className: 'constructor-variant',
          content: captionBelow ? [item.control, label] : [label, item.control]
        });
      })
    });
  }
  function editableDemo(options) {
    return options.surface(Signal.editableLabel({
      text: options.value,
      typography: options.typography || 'body',
      tagName: options.tagName || 'span',
      className: options.displayClassName,
      tooltip: 'Editable name.',
      label: options.label || 'Editable label',
      commitLabels: { busyLabel: "Saving changes…" },
      onEdited: function (name) { return new Promise(function (resolve) { setTimeout(function () { resolve(name); }, 2000); }); },
    }));
  }
  function inlineDocumentToolbarFixture() {
      var actions=[['add-p','add','Add paragraph'],['del-p','delete','Delete paragraph'],['undo','undo','Undo'],['redo','redo','Redo'],['save','check','Save changes'],['cancel','close','Discard changes']].map(function(entry){
        return Signal.iconButton({icon:Signal.materialIcon({symbol:entry[1],encoding:'base64'}),label:entry[2],title:entry[2],disabled:entry[0]==='redo'||entry[0]==='save',attributes:{'data-inline-command':entry[0]}});
      });
      var panel=Signal.floatingPanel({presentation:'toolbar',role:'toolbar',className:['inline-document-editor','inline-edit-toolbar'],attributes:{'data-inline-toolbar-fixture':'','aria-label':'Editing tools'},content:Signal.actionGroup({layout:'toolbar',actions:actions})});
      panel.style.position='relative';panel.style.inset='auto';return panel;
  }
  // REQ-PAP-361 (#1069): hidden authored text revealed while inline editing.
  function inlineRevealedFixture() {
      var stage=Signal.node('div',{attributes:{'data-inline-revealed-fixture':''}});
      var visible=Signal.node('p',{text:'Billed every month, cancel anytime.'});
      var hidden=Signal.node('p',{attributes:{hidden:'','data-papyrus-inline-revealed':'block'}});
      var label=Signal.node('span',{className:['caption','inline-revealed-label'],attributes:{'data-papyrus-inline-editor':'revealed-label'}});
      label.append(Signal.materialIcon({symbol:'visibility_off',size:16,encoding:'base64'}),Signal.node('span',{text:'Hidden in the document'}));
      hidden.append(label,'Billed once a year, two months free.');
      stage.append(visible,hidden);return stage;
  }
  var examples = {
    libraryTreeWorkspace: function () {
      var summary={state:'current',label:'Summary',text:'Planning, decisions and source material.'};
      var tree={scope:{id:'sample/folder/root',title:'my library',count:2,directCount:1,summary:summary,actionPolicy:{addDocument:true,addFolder:true,deleteFolder:false}},documents:[{id:'sample/document/one'}],children:[{scope:{id:'sample/folder/project',title:'Projects',count:1,directCount:1,summary:summary,actionPolicy:{addDocument:true,addFolder:true,deleteFolder:false}},documents:[{id:'sample/document/two'}],children:[]}]};
      var stage=Signal.node('div',{className:'library-tree-workspace-specimen'});
      var archive=Signal.switchControl({label:'Show archived documents',checked:false,onChange:function(){}});
      // DET-PAP-360 (issue #1185): My current work above the library root.
      var workCard=function(id){var states={'sample/document/two':{activity:{text:'Needs attention',variant:'caution'}},'sample/document/one':{current:{label:'Open now'}}};return Signal.referencePreview(Object.assign({id:id,kind:'document',layout:'flow',title:'Scope and decisions',supporting:'Version 1',path:'my library / Projects',actionPlacement:'center',actionPresentation:'overlay',summaryPresentation:'overlay',archived:false,summary:summary,preview:{state:'ready',html:'<h1>Scope and decisions</h1><p>Saved authored content.</p>'},onOpen:function(){},labels:{openEntry:'Open',reveal:'Show in my library',close:'Close'},actions:{onOpenEntry:function(){},onReveal:function(){},onClose:function(){}}},states[id]||{}));};
      var currentWork={title:'My current work',supporting:'2 documents open · 1 needs you',count:2,needsYou:1,countLabel:'2 documents open, 1 needs you',controls:Signal.switchControl({label:'Group by activity',checked:true,onChange:function(){}}),
        sections:[{id:'needs',title:'Needs you',ids:['sample/document/two']},{id:'open',title:'Open',ids:['sample/document/one']}],empty:{title:'No documents open',supporting:'Open a document from my library, or start a new one, and it appears here.'},createPreview:workCard};
      stage.append(Signal.libraryTreeWorkspace({tree:tree,archiveControl:archive,currentWork:currentWork,createPreview:function(item){return Signal.referencePreview({id:item.id,kind:'document',layout:'flow',title:'Scope and decisions',supporting:'Version 1',path:item.path,actionPlacement:'center',actionPresentation:'overlay',summaryPresentation:'overlay',archived:false,summary:summary,preview:{state:'ready',html:'<h1>Scope and decisions</h1><p>Saved authored content.</p>'},onOpen:function(){},actions:{onArchive:function(){}}});},folderActions:{onAddDocument:function(){},onAddFolder:function(){}}}));
      return stage;
    },
    workspaceSwitcher: function () {
      // DET-PAP-282 / issue #1185: the current-document identity only.
      var entries = [{ documentId: 'launch', title: 'Autumn launch plan', version: { text: 'Version 4' } }];
      var control;
      control = Signal.workspaceSwitcher({ entries: entries, activeDocumentId: 'launch',
        onRename: function (id, title) { entries[0].title = title; Signal.workspaceSwitcher.configure(control, { entries: entries }); return Promise.resolve(); }
      });
      return control;
    },
    navigationRail: function () {
      // REQ-PAP-367 / DET-PAP-361 (issue #1191): the workspace rail, Document current.
      var items = [
        { id: 'library', symbol: 'folder', label: 'Library', group: 'primary', controlId: 'specimen-rail-library', badge: { content: '2', color: 'caution' } },
        { id: 'document', symbol: 'description', label: 'Document', group: 'primary', controlId: 'specimen-rail-document', current: true },
        { id: 'style', symbol: 'palette', label: 'Style', group: 'primary', controlId: 'specimen-rail-style' },
        { id: 'people', symbol: 'groups', label: 'People', group: 'secondary', controlId: 'specimen-rail-people' },
        { id: 'communications', symbol: 'inbox', label: 'Communications', group: 'secondary', controlId: 'specimen-rail-communications', badge: { content: '3', color: 'info' } },
        { id: 'outgoing', symbol: 'outbox', label: 'Outgoing', group: 'secondary', controlId: 'specimen-rail-outgoing', badge: { content: '1', color: 'caution' } },
        { id: 'settings', symbol: 'settings', label: 'Settings', group: 'secondary', controlId: 'specimen-rail-settings', disabled: true, disabledTooltip: 'Available when Papyrus has finished' }
      ];
      var rail = Signal.navigationRail({ label: 'Workspaces', items: items,
        onSelect: function (id) { Signal.navigationRail.configure(rail, { items: items.map(function (item) { return Object.assign({}, item, { current: item.id === id }); }) }); } });
      rail.id = 'specimen-workspace-rail';
      // Issue #1409: the rail sits on the window frame beside an inset sheet.
      return Signal.node('div', { className: ['navigation-rail-specimen', 'app-frame'], content: [rail,
        Signal.node('div', { className: 'app-sheet', content: [Signal.node('p', { className: 'caption', text: 'Workspace sheet' })] })] });
    },
    node: function () { return Signal.node('p', { text: 'Safe text node' }); },
    button: function () { return labelledVariants([
      { label: 'Secondary', control: Signal.button({ text: 'Continue', variant: 'secondary' }) },
      { label: 'Primary', control: Signal.button({ text: 'Continue', variant: 'primary' }) },
      { label: 'Quiet', control: Signal.button({ text: 'Cancel', variant: 'quiet' }) },
      { label: 'Quiet with leading symbol', control: Signal.button({ text: 'Back to all Agent Plugins / MCP', variant: 'quiet', leadingSymbol: 'arrow_back' }) },
      { label: 'Danger secondary', control: Signal.button({ text: 'Disconnect', variant: 'danger-secondary' }) },
      { label: 'Danger primary', control: Signal.button({ text: 'Delete', variant: 'danger-primary' }) },
      { label: 'Caution', control: Signal.button({ text: 'Archive', variant: 'caution' }) },
      { label: 'Success', control: Signal.button({ text: 'Unarchive', variant: 'success' }) },
      // REQ-PAP-387 (issue #1486): a labelled action inside a contextual toolbar.
      { label: 'Toolbar', control: Signal.floatingPanel({ presentation: 'toolbar', role: 'toolbar', attributes: { 'aria-label': 'Comment', style: 'position:relative;inset:auto' }, content: Signal.button({ text: 'Comment', variant: 'toolbar', leadingSymbol: 'comment' }) }) },
      { label: 'Stop', control: Signal.button({ text: 'Stop', state: 'stop' }) },
      { label: 'Disabled', control: Signal.button({ text: 'Continue', disabled: true }) }
    ]); },
    materialIcon: function () { return labelledVariants([{label:'Path',control:Signal.materialIcon({})},{label:'Embedded base64 asset',control:Signal.materialIcon({encoding:'base64'})}]); },
    iconButton: function () { return labelledVariants([
      { label: 'Microphone — capturing', control: Signal.iconButton({ label: 'Stop dictation', symbol: 'mic', className: 'mic-recording', attributes: { 'aria-pressed': 'true' } }) },
      { label: 'Microphone — getting ready', control: Signal.iconButton({ label: 'Stop dictation', symbol: 'mic', className: 'mic-opening', attributes: { 'aria-pressed': 'true' } }) },
      { label: 'Graph — active', control: Signal.iconButton({ label: 'Show document', symbol: 'hub', variant: 'primary', attributes: { 'aria-pressed': 'true' } }) },
      { label: 'Graph — inactive', control: Signal.iconButton({ label: 'Show references', symbol: 'hub', attributes: { 'aria-pressed': 'false' } }) },
      { label: 'Secondary', control: Signal.iconButton({ label: 'Close example', variant: 'secondary' }) },
      { label: 'Primary', control: Signal.iconButton({ label: 'Create example', variant: 'primary', symbol: 'add' }) },
      { label: 'Quiet', control: Signal.iconButton({ label: 'New document example', variant: 'quiet', symbol: 'add' }) },
      { label: 'Danger secondary', control: Signal.iconButton({ label: 'Delete example', variant: 'danger-secondary', symbol: 'delete' }) },
      { label: 'Disabled', control: Signal.iconButton({ label: 'Close example', disabled: true }) },
      { label: 'Info 3', control: Signal.iconButton({ label: 'Share', symbol: 'share', badge: { content: '3', color: 'info' } }) },
      { label: 'Error 99+', control: Signal.iconButton({ label: 'Share', symbol: 'share', badge: { content: '99+', color: 'error' } }) },
      { label: 'Success check', control: Signal.iconButton({ label: 'Download', symbol: 'download', badge: { content: Signal.materialIcon({ symbol: 'check', size: 12 }), color: 'success' } }) },
      { label: 'Caution check', control: Signal.iconButton({ label: 'Download', symbol: 'download', badge: { content: Signal.materialIcon({ symbol: 'check', size: 12 }), color: 'caution' } }) },
      { label: 'Empty overlay', control: Signal.iconButton({ label: 'Share', symbol: 'share', badge: { content: 0, color: 'info' } }) }
    ]); },
    actionMenu: function () { return Signal.node('div', { className: 'stack', content: [
      Signal.actionMenu({ label: 'Actions for Aurora', items: [
        { id: 'picker', label: 'Hide from Style picker', symbol: 'toggle_on' },
        { id: 'default', label: 'Use for new documents', symbol: 'new_releases' },
        { id: 'delete', label: 'Delete Aurora', symbol: 'delete', variant: 'danger' }
      ] }),
      Signal.actionMenu({ label: 'Zoom level: 100%', triggerText: '100%', items: [
        { id: '50', label: '50%', checked: false },
        { id: '75', label: '75%', checked: false },
        { id: '100', label: '100% (Actual size)', checked: true },
        { id: '125', label: '125%', checked: false },
        { id: '150', label: '150%', checked: false },
        { id: '200', label: '200%', checked: false }
      ] })
    ] }); },
    floatingAction: function () { return Signal.floatingAction({ label: 'New document' }); },
    badge: function () { return Signal.node('div', { className: 'stack', content: [Signal.badge({ text: 'Healthy', variant: 'success', tooltip: 'Server is responding.' }), Signal.badge({ text: 'Archive', leading: { symbol: 'folder' } }), Signal.badge({ text: 'Project', leading: { symbol: 'folder', action: { label: 'Open project location', tooltip: 'Reveal project location' } }, action: { label: 'Remove project', tooltip: 'Detach project', symbol: 'close', danger: true } })] }); },
    referencePreview: function () { var preview=Signal.referencePreview({id:'sample',kind:'document',title:'Launch brief',detail:'Nordic Paper',versionBadge:{text:'Modified from version 4',variant:'caution'},html:'<h1>Launch brief</h1><p>A miniature document.</p>',canExpandIncoming:true}); preview.style.position='relative';preview.style.width='min(196px, 100%)';var folder=Signal.referencePreview({id:'missing-directory',kind:'directory',title:'Atlas assets',detail:'/Unavailable/Atlas',available:false});folder.style.position='relative';folder.style.width='min(196px, 100%)';var libFolder=Signal.referencePreview({id:'library-folder',kind:'library_folder',title:'Research',detail:'Folder in your library',available:true});libFolder.style.position='relative';libFolder.style.width='min(196px, 100%)';var flow=Signal.referencePreview({id:'flow-sample',kind:'document',title:'Browse preview',layout:'flow',detail:'Plain notes',html:'<h1>Browse preview</h1><p>Saved content miniature.</p>',summary:{state:'pending',label:'Summary pending',text:null}});var asyncPreviews=['pending','ready','unavailable'].map(function(state){return Signal.referencePreview({id:'async-'+state,kind:'document',title:'Saved preview '+state,layout:'flow',preview:{state:state,html:'<h1>Saved content</h1>',reason:state==='unavailable'?'Saved source cannot be read.':undefined},actions:{onDelete:function(){},onTransfer:function(){}}});});var contentPreviews=[false,true].map(function(archived,index){return Signal.referencePreview({id:'content-card-'+index,kind:'document',layout:'flow',actionPresentation:'overlay',summaryPresentation:'overlay',actionPlacement:'center',title:'Scope and decisions',titleNode:Signal.editableLabel({text:'Scope and decisions',tagName:'h3',typography:'body',kind:'document'}),supporting:'Version '+index,path:index?'Other identity / my library / Projects / Scope and decisions':undefined,size:174,archived:archived,html:'<h1>Scope and decisions</h1><p>Complete authored document preview.</p>',summary:{state:'current',label:'Summary',text:'Purpose, evidence and agreed next steps. Cached summaries do not change the authored page.'},onOpen:function(){},actions:{onMove:function(){},onGraph:function(){},onTransfer:function(){},onArchive:function(){},onUnarchive:function(){},onDelete:function(){}}});});return Signal.node('div',{content:[preview,folder,libFolder,flow].concat(asyncPreviews,contentPreviews)}); },
    referenceGraph: function () { var graph=Signal.referenceGraph({nodes:[{id:'brief',kind:'document',title:'Launch brief',detail:'Nordic Paper',html:'<h1>Launch brief</h1>'},{id:'budget',kind:'document',title:'Launch budget',html:'<h1>Launch budget</h1>'}],edges:[{source:'brief',target:'budget',usage:'used',accessedVersion:'v2',currentVersion:'v3',freshness:'outdated',resolution:'available',document_available:true,exact_version_available:false},{source:'budget',target:'brief',usage:'parked',accessedVersion:'v4',currentVersion:'v4'}],roots:['brief'],versionBadge:()=>({text:'Version 4',variant:'success'})});graph.style.height='560px';return graph; },
    previewCollection: function () {
      var panel=Signal.insightPanel({labels:{region:'Preview collection summary'}});
      var previews=['current','pending','unavailable'].map(function(state,index){return Signal.referencePreview({id:'collection-'+index,kind:'document',layout:'flow',title:['Launch brief','Working notes','Missing source'][index],detail:'Saved version',html:'<h1>Saved preview</h1><p>Recognize this document before opening it.</p>',summary:{state:state,label:'Summary '+state,text:state==='current'?'A short saved summary, revealed without widening the preview.':null},summaryPresentation:'external',onInspect:function(item,event){panel.controller.show(item,{anchor:event.currentTarget});},onShowSummary:function(item,event){panel.controller.show(item,{anchor:event.currentTarget,pinned:true});}});});
      return Signal.node('div',{content:[Signal.previewCollection({layout:'shelf',title:'Focus to explore',items:previews}),panel]});
    },
    turnNote: function () {
      return Signal.node('div',{className:'chat',content:[Signal.node('div',{className:'msg assistant',text:'Section 2 sets the deadline to 14 November 2026.'}),Signal.turnNote({text:'No changes were made to the document'})]});
    },
    summaryText: function () {
      return Signal.node('div',{className:'stack',content:[Signal.summaryText({text:'**Coastal routes** connect the harbor with nearby islands.\n\n- Maps guide the voyage.\n- Lanterns mark the arrival.'}),Signal.summaryText({presentation:'plain',text:'**Coastal routes** connect the harbor.\n\nMaps and lanterns support the voyage.'}),Signal.card({title:'Harbor collection',supporting:Signal.summaryText({presentation:'supporting',text:'## Routes and arrivals\n\n**Coastal routes** connect the harbor.\n\nMaps and lanterns support the voyage.'})})]});
    },
    insightPanel: function () {
      var panel=Signal.insightPanel({labels:{region:'Cached document summary'}});
      panel.controller.show({id:'insight-example',kind:'document',title:'Launch brief',model:'Bonsai · Local',summary:{state:'current',label:'Summary ready',text:'This brief explains the launch sequence and the remaining checks. The preview stays compact while this separate region shows the complete cached summary.'}});
      return panel;
    },
    folderStrip: function () {
      var panel=Signal.insightPanel({labels:{region:'Folder summary specimen'}});
      var items=[{id:'projects',title:'Projects',kind:'folder',count:12,summary:{state:'pending',label:'Summary pending'}},{id:'research',title:'Research',kind:'folder',count:7,summary:{state:'partial',label:'Partial coverage',text:'Interview findings and source notes; one document is awaiting preparation.'}}];
      return Signal.node('div',{content:[Signal.folderStrip({title:'Browse folders',items:items,onOpen:function(item){panel.controller.show(item);},onInspect:function(item){panel.controller.show(item);},onShowSummary:function(item){panel.controller.show(item);}}),panel]});
    },
    previewSpace: function () {
      var space;
      var items=Array.from({length:6},function(_,index){var id='space-'+index;return Signal.referencePreview({id:id,kind:'document',layout:'flow',title:['Project Atlas','Launch brief','Research notes','Design journal','Meeting decisions','Release checklist'][index],detail:'Saved preview',html:'<style>body{font:22px system-ui;padding:36px;color:#28303b}h1{font-size:40px}p{line-height:1.6}section{border-top:2px solid #365d7e}</style><h1>Project notes</h1><p>A saved document becomes the focal plane. Its local miniature width remains unchanged as the camera moves.</p><section><h2>Next steps</h2><p>Review the proposal, record decisions and bring the document forward.</p></section>',onOpen:function(){space.controller.focusItem(id);}});});
      space=Signal.previewSpace({scope:{id:'gallery',title:'Click a document to move closer'},items:items});return space;
    },
    navigationHeading: function () {
      var plain=Signal.pageHeader({heading:Signal.navigationHeading({title:'Projects',href:'#library-sidebar',label:'Open folder: Projects'})});
      var examples=[['Archive',250,60],['Project notes',110,60],['Archive',26,100],['Project decisions and research findings for next quarter',75,25],['Archive',0,60],['Archive',10,10]].map(function(example){var heading=Signal.navigationHeading({title:example[0],href:'#library-sidebar',presentation:'region'}),cell=Signal.node('div',{content:heading});cell.style.width=example[1]+'px';cell.style.height=example[2]+'px';requestAnimationFrame(function(){heading.controller.layout({width:example[1],height:example[2]});});return cell;});
      return Signal.node('div',{content:[plain,...examples]});
    },
    previewRegion: function () {
      var panel=Signal.insightPanel({labels:{region:'Nested region summary'}}),stage=Signal.node('div'),current;
      var project={id:'region-projects',href:'#library-sidebar',kind:'folder',title:'Projects',count:5,directCount:4,summary:{state:'current',label:'Cached folder summary',text:'Four planning documents and a Routes subfolder.'}};
      function inspect(item){panel.controller.show(item);}
      function page(id,title){return Signal.referencePreview({id:id,kind:'document',layout:'flow',title:title,detail:'Illustrative preview',html:'<h1>'+title+'</h1><p>A saved-content miniature, contained by its folder.</p>'});}
      function render(focused){
        current?.controller.destroy();
        var child=Signal.previewRegion({scope:{id:'region-routes',href:'#library-sidebar',title:'Routes',count:1,directCount:1},presentation:'closed',onOpen:function(){inspect({...project,title:'Routes'});}});
        var previews=['Project scope','Milestones','Risks and assumptions','Team handover'].slice(0,focused?4:2).map(function(title,index){return page('region-project-'+index,title);});
        var region=Signal.previewRegion({scope:project,presentation:focused?'expanded':'overview',items:previews,children:[child],onOpen:focused?null:function(){render(true);},onInspect:inspect,onShowSummary:inspect});
        current=Signal.previewRegion({scope:{id:'region-library',href:'#library-sidebar',title:'Library',count:6,directCount:1},presentation:focused?'ancestor':'root',items:focused?[]:[page('region-root-doc','Library note')],children:[region],onOpen:focused?function(){render(false);}:null});stage.replaceChildren(current);
      }
      render(false);
      var expanded=Signal.previewRegion({scope:{id:'region-research',title:'Research',count:1,directCount:1},items:[page('region-research-note','Research notes')]});
      var ancestor=Signal.previewRegion({scope:{id:'region-parent',href:'#library-sidebar',title:'Parent boundary',count:1,directCount:0},presentation:'ancestor',children:[expanded],onOpen:function(){render(false);}});
      var empty=Signal.previewRegion({scope:{id:'region-empty',title:'Future plans',count:0,directCount:0},presentation:'expanded'});
      return Signal.node('div',{className:'stack',content:[stage,ancestor,empty,panel]});
    },
    previewFooter: function () {
      var status=Signal.node('p',{className:'caption',text:'Hover or focus the actions. On touch the actions stay visible.'});
      var footer=Signal.previewFooter({details:Signal.card({framed:false,contentOrder:'preview',title:'Project scope',supporting:'Planning · Version 1'}),actions:Signal.actionGroup({actions:[Signal.iconButton({symbol:'delete',label:'Delete example document',onClick:function(){status.textContent='Delete intent for the example document.';}}),Signal.iconButton({symbol:'content_copy',label:'Copy example to another identity',onClick:function(){status.textContent='Copy intent; the source document is preserved.';}})]})});
      return Signal.node('div',{className:'stack',content:[footer,status]});
    },
    previewOverlay: function () {
      var status=Signal.node('p',{className:'caption',text:'Hover or focus a preview. A smaller borderless warm sticky note tilts over the page; actions retain their solid neutral colors and have tooltips. The title and context remain below. Active and archived examples publish intent only.'});
      function sample(archived,key){return Signal.referencePreview({id:key||'overlay-'+archived,kind:'document',layout:'flow',title:archived?'Archived decisions':'Project scope',detail:'Planning · Version 1',html:'<h1>Project scope</h1><p>Purpose, evidence and next steps.</p>',archived:archived,actionPresentation:'overlay',summaryPresentation:'overlay',summary:{state:'current',label:'Cached summary',text:'Scope, evidence and decisions for the project, with the next steps recorded alongside the source.'},onOpen:function(){status.textContent='Open the document directly.';},actions:{onArchive:function(item){status.textContent='Archive '+item.id;},onUnarchive:function(item){status.textContent='Unarchive '+item.id;},onDelete:function(item){status.textContent='Delete '+item.id;},onTransfer:function(item){status.textContent='Copy to another identity '+item.id;}}});}
      var folder=Signal.node('div',{className:'preview-overlay-demo',content:Signal.card({title:'Empty subfolder',supporting:'The folder can contain documents only.'})});
      folder.append(Signal.previewOverlay({owner:folder,inset:'region',actions:Signal.actionGroup({layout:'context',actions:[Signal.folderCreate({name:'Empty subfolder',canCreateFolder:false,unavailable:'omit',tooltips:true,onAddDocument:function(){status.textContent='Create document in empty subfolder.';}}),Signal.iconButton({symbol:'delete',tooltip:true,label:'Delete empty folder',onClick:function(){status.textContent='Delete empty folder.';}})]})}));
      var stage=Signal.node('div'),space,panel=Signal.insightPanel({presentation:'region',boundary:stage,labels:{region:'Connected folder summary'}});
      var scopes=[{id:'linked-library',title:'Library',count:4,directCount:1},{id:'linked-projects',title:'Projects',count:3,directCount:1},{id:'linked-notes',title:'Notes',count:2,directCount:2},{id:'linked-empty',title:'Empty folder',count:0,directCount:0}].map(function(row){return {...row,kind:'folder',href:'#preview-overlay',summary:{state:row.count?'current':'empty',label:row.count?'Cached summary':'Empty folder',text:row.count?'Project notes and decisions.':'This folder contains no documents.'}};});
      var tree={scope:scopes[0],items:[sample(false,'overlay-library')],children:[{scope:scopes[1],items:[sample(false,'overlay-projects')],children:[{scope:scopes[2],items:[],children:[]},{scope:scopes[3],items:[],children:[]}]}]};
      function intent(item){status.textContent='Folder action '+item.id;}
      space=Signal.librarySpace({tree:tree,interaction:'heading',countPresentation:'inspection',continuation:'hint',folderActions:{onAddDocument:intent,onAddFolder:intent,onDelete:intent},onChange:function(){panel.controller.clear();},onInspect:function(item,event){panel.controller.show(item,{anchor:event.anchor,connectionTarget:event.connectionTarget,returnFocus:event.currentTarget});},onInspectEnd:function(_item,event){panel.controller.leave(event);}});stage.append(space,panel);
      var centered=Signal.referencePreview({id:'centered-overlay-tools',kind:'document',layout:'flow',title:'Saved preview unavailable',titleNode:Signal.editableLabel({text:'Saved preview unavailable',tagName:'h3',typography:'body',kind:'document'}),supporting:'Version 0',size:174,archived:false,actionPresentation:'overlay',summaryPresentation:'overlay',actionPlacement:'center',preview:{state:'unavailable',reason:'This saved miniature cannot be read.'},summary:{state:'stale',label:'Summary stale',text:'The complete cached summary remains available even while its saved miniature cannot be read.\n\nRetry, Move, Copy, Graph and Archive form one compact centered toolbar.'},onRetry:function(){status.textContent='Retry the saved miniature.';},actions:{onMove:function(){status.textContent='Move intent.';},onTransfer:function(){status.textContent='Copy intent.';},onGraph:function(){status.textContent='Graph intent.';},onArchive:function(){status.textContent='Archive intent.';}}});
      var pending=sample(false,'overlay-pending');pending.controller.setSummary({state:'unavailable',label:'Summary pending',text:null});
      return Signal.node('div',{className:'stack',content:[sample(false),sample(true),Signal.node('div',{content:centered}),pending,folder,stage,status]});
    },
    overviewNavigator: function () {
      var status=Signal.node('p',{className:'caption',text:'Click a region, drag its viewport or move the overview with its handle.'}),stage=Signal.node('div',{className:'overview-navigator-demo'}),navigator;
      navigator=Signal.overviewNavigator({onNavigate:function(value){var state=navigator.controller.snapshot();state.camera=value.mode==='fit'?{zoom:1,panX:0,panY:0}:{zoom:2,panX:state.bounds.width/2-value.x*2,panY:state.bounds.height/2-value.y*2};navigator.controller.configure(state);status.textContent=value.mode+' '+value.regionId;}});
      stage.append(navigator);function configure(){var box=stage.getBoundingClientRect(),w=box.width||280,h=box.height||240;navigator.controller.configure({world:{width:w,height:h},bounds:{width:w,height:h},camera:{zoom:2,panX:-w*.3,panY:-h*.3},regions:[{id:'all',parentId:null,title:'Library',count:10,x:0,y:0,width:w,height:h,match:false},{id:'direct',parentId:'all',title:'Library documents',count:6,x:0,y:0,width:w*.6,height:h,match:false},{id:'projects',parentId:'all',title:'Projects',count:4,x:w*.6,y:0,width:w*.4,height:h,match:true}]});}if(window.requestAnimationFrame)window.requestAnimationFrame(configure);else configure();return Signal.node('div',{className:'stack',content:[stage,status]});
    },
    regionContents: function () {
      var folders=[{id:'atlas',title:'Atlas'},{id:'future',title:'Future plans'}];
      return Signal.node('div',{className:'stack',content:[Signal.regionContents({folders:folders,documentCount:580}),Signal.regionContents({folders:folders,documentCount:580,presentation:'compact'}),Signal.regionContents({folders:[],documentCount:900}),Signal.regionContents({folders:[],documentCount:0})]});
    },
    documentView: function () { var view=Signal.documentView({id:'reading-example',title:'Launch brief',caption:'Authored design example',html:'<style>body{font:18px/1.5 system-ui;background:white;color:#293139;padding:30px}h1{font-size:36px}</style><h1>Launch brief</h1><p>The complete source opens directly at reading size.</p><p>Return preserves the Library camera and source search.</p>',onReturn:function(){}});view.style.height='560px';return view; },
    librarySpace: function () {
      var stage=Signal.node('div'),space,panel=Signal.insightPanel({presentation:'slideout',labels:{region:'Cached summary'}}),status=Signal.node('p',{className:'caption',text:'Illustrative hierarchy. All framed regions use the same compact inset at every zoom. Narrow areas use one or two lines of cached text when it fits; full-size previews retain priority. Click a title to enter, then again to return to its parent. Area and overview clicks enter; actions publish intent only.'});
      var scopes=[{id:'space-library',title:'Library',count:6,directCount:1,parent:null},{id:'space-projects',title:'Projects',count:5,directCount:4,parent:'space-library'},{id:'space-routes',title:'Routes',count:1,directCount:1,parent:'space-projects'},{id:'space-future',title:'Future plans',count:0,directCount:0,parent:'space-projects'}].map(function(scope){return {...scope,href:'#library-space',kind:'folder',summary:{state:scope.count?'current':'empty',label:'Illustrative folder summary',text:scope.count?'Plans, decisions and project notes. Subfolders hold related routes and future work.':'This folder contains no documents.'}};});
      function inspect(item,event,pinned){panel.controller.show(item,{anchor:event.currentTarget.closest('.rg-node')||event.currentTarget,returnFocus:event.currentTarget,pinned:Boolean(pinned)});}
      function page(scope,index){var title=scope.title+' notes '+(index+1);var card=Signal.referencePreview({id:scope.id+'-doc-'+index,kind:'document',layout:'flow',readOnly:scope.id==='space-routes',actionPresentation:scope.id==='space-routes'?'overlay':undefined,title:title,detail:'Illustrative · Version 1',html:'<h1>'+title+'</h1><p>Saved source preview. The page is always the same size.</p>',summary:{state:'current',label:'Illustrative document summary',text:'Plans and decisions, with observations and next steps. This cached text slides from behind the preview.'},summaryPresentation:scope.id==='space-routes'?'overlay':'external',onOpen:function(){status.textContent='Open '+title+' directly.';panel.controller.clear();},actions:{onDelete:function(item){status.textContent='Delete intent for '+item.id;},onTransfer:function(item){status.textContent='Copy-to-identity intent for '+item.id+'; source preserved.';}},onInspect:inspect,onInspectEnd:function(_item,event){panel.controller.leave(event);},onShowSummary:function(item,event){inspect(item,event,true);}});card.controller.setSummary({state:'current',label:'Cached summary',text:'Plans and decisions, with observations and next steps.'});return card;}
      function tree(scope){return {scope:{...scope,directSummary:{state:'current',label:'Illustrative document summary',text:scope.id==='space-library'?'A saved library note provides a starting point for project work.':'Project plans and decisions establish the working direction.'},actionPolicy:{addDocument:true,addFolder:scope.id==='space-library'||scope.id==='space-projects',deleteFolder:scope.count===0}},documents:Array.from({length:scope.directCount},function(_,index){return {id:scope.id+'-doc-'+index};}),children:scopes.filter(function(child){return child.parent===scope.id;}).map(tree)};}
      space=Signal.librarySpace({tree:tree(scopes[0]),folderActions:{onAddDocument:function(item){status.textContent='Add document in '+item.id;},onAddFolder:function(item){status.textContent='Add folder in '+item.id;},onDelete:function(item){status.textContent='Delete empty folder '+item.id;}},createPreview:function(item){var scope=scopes.find(function(row){return row.id===item.parentId;});return page(scope,Number(item.id.slice(item.id.lastIndexOf('-')+1)));},onChange:function(){panel.controller.clear();},onInspect:inspect,onInspectEnd:function(_item,event){panel.controller.leave(event);},onShowSummary:function(item,event){inspect(item,event,true);}});stage.append(space,panel);
      const specimenPage=stage.querySelector('.rg-node--actionable');if(specimenPage){const canvas=document.createElement('canvas');canvas.width=424;canvas.height=600;const context=canvas.getContext('2d');context.fillStyle='#fff';context.fillRect(0,0,424,600);context.fillStyle='#276aa6';context.fillRect(32,38,360,6);context.font='bold 25px Georgia';context.fillText('Stored first-page image',32,85);context.font='16px system-ui';context.fillText('Canonical image miniature',32,122);specimenPage.controller.setPreview({state:'ready',imageUrl:canvas.toDataURL('image/png')});}

      space.controller.setSummary(scopes[0].id,{state:'current',label:'Summary',text:'Current cached descriptions update without replacing document cards or their controls.'});
      var search=Signal.field({type:'search',label:'Search example documents',placeholder:'Search saved document text',onInput:function(event){var query=event.target.value.trim().toLowerCase(),ids=[];for(var scope of scopes)for(var index=0;index<scope.directCount;index++){var title=scope.title+' notes '+(index+1),text=title+' Saved source preview. The page is always the same size.';if(query&&text.toLowerCase().includes(query))ids.push(scope.id+'-doc-'+index);}space.controller.setMatches(ids,{query:query});}});
      return Signal.node('div',{className:'stack',content:[Signal.fieldGroup({control:search}),stage,status]});
    },
    previewMap: function () {
      var stage=Signal.node('div'),current,panel=Signal.insightPanel({labels:{region:'Library map summary'}});
      var scopes=[
        {id:'map-library',title:'Library',count:6,directCount:1,parent:null},
        {id:'map-projects',title:'Projects',count:5,directCount:4,parent:'map-library'},
        {id:'map-routes',title:'Routes',count:1,directCount:1,parent:'map-projects'},
        {id:'map-future',title:'Future plans',count:0,directCount:0,parent:'map-projects'}
      ].map(function(scope){return {...scope,href:'#library-sidebar',kind:'folder',summary:{state:scope.count?'current':'empty',label:'Illustrative folder summary',text:scope.count?scope.count+' documents, including subfolders.':'This folder contains no documents.'}};});
      function page(scope,index){return Signal.referencePreview({id:scope.id+'-doc-'+index,kind:'document',layout:'flow',title:scope.title+' notes '+(index+1),detail:'Illustrative preview',html:'<h1>'+scope.title+'</h1><p>Saved source content, projected inside its folder.</p>'});}
      function children(id){return scopes.filter(function(scope){return scope.parent===id;});}
      function tree(scope){return {scope:scope,items:Array.from({length:scope.directCount},function(_,index){return page(scope,index);}),children:children(scope.id).map(tree)};}
      function inspect(scope){panel.controller.show(scope);}
      function overview(){
        current?.controller.destroy();panel.controller.clear();
        current=Signal.previewMap({tree:tree(scopes[0]),onOpen:function(scope){readable(scope);},onInspect:inspect,onShowSummary:inspect,onZoomIn:function(){readable(scopes[1]);}});stage.replaceChildren(current);
      }
      function readable(scope){
        current?.controller.destroy();panel.controller.clear();
        var entries=children(scope.id).map(function(child){return Signal.previewRegion({scope:child,presentation:'closed',onOpen:readable});});
        var inner=Signal.previewRegion({scope:scope,items:Array.from({length:scope.directCount},function(_,index){return page(scope,index);}),children:entries,onInspect:inspect,onShowSummary:inspect});
        current=Signal.previewRegion({scope:scopes[0],presentation:'ancestor',children:[inner],onOpen:overview,onOverview:overview});stage.replaceChildren(current);
      }
      overview();return Signal.node('div',{className:'stack',content:[stage,panel]});
    },

    tooltip: function () { return Signal.tooltip({ text: 'A short supporting explanation.', hidden: false }); },
    editableLabel: function () {
      var primary = editableDemo({ value: 'Quarterly report', label: 'Editable label', surface: function (title) { return Signal.node('div', { className: 'editable-label-demo', content: title, attributes: { 'data-editable-label-demo': '' } }); } });
      var narrow = editableDemo({ value: 'BCG & BCG X AI, Data & Cloud Ecosystem Overview and Technical Roadmap', label: 'Narrow card editable label', surface: function (title) {
        var card = Signal.node('div', { className: 'rg-preview-caption', content: title, attributes: { 'data-editable-label-narrow-demo': '' } });
        card.style.width = '174px';
        return card;
      } });
      return Signal.node('div', { className: 'stack', content: [primary, narrow] });
    },
    fingerprint: function () { return Signal.fingerprint({ value: 'bcaac09e6fa44fc3126428d72ca238be511afc6f655407065f60e1380224a411' }); },
    snackbar: function () { return Signal.snackbar({ title: 'Connection failed', supporting: 'Transient feedback uses frameless Card content inside its live region.', kind: 'error', actions: Signal.button({ text: 'Retry' }) }); },
    banner: function () { return Signal.banner({ title: 'Shared document', detail: 'Read-only', info: true }); },
    skillPicker: function () {
      return Signal.skillPicker({ items: [
        { name: 'summarize', description: 'Condense the document to its key points.' },
        { name: 'translate', description: 'Translate the document, keeping names and formatting.' },
        { name: 'review', description: 'Read critically and comment without changing anything.' }
      ], activeIndex: 0 });
    },
    commentCompose: function () {
      return Signal.commentCompose({
        rich: true,
        value: 'This opening works well — keep the direct address.',
        cancelLabel: 'Cancel', sendActions: [{id:'style',label:'Only for this style',onSend:function(){}},{id:'working',label:'For all styles',onSend:function(){}}]
      });
    },
    commentReference: function () {
      return Signal.node('div', { className: 'msg user', content: [
        Signal.commentReference({
          meta: 'Commented passage',
          quote: 'The opening hours are now extended on weekends.',
          onClick: function () {}
        }),
        Signal.node('p', { content: [
          Signal.node('span', { className: 'msg-skill', text: '/review' }),
          ' Clarify Saturday hours using ',
          Signal.node('button', { className: 'msg-mention', attributes: { type: 'button' }, text: '@Schedule notes' })
        ] })
      ] });
    },
    reviewPane: function () {
      function paneVariant(label, control) {
        return Signal.node('div', { className: 'stack', content: [
          Signal.node('small', { className: 'caption', text: label }),
          control
        ] });
      }
      var labels = { heading: 'YOUR REVIEW', clone: 'Clone to address feedback', share: 'Share comments' };
      var writing = Signal.reviewPane({
        labels: labels,
        count: '3 comments',
        sourceTitle: 'Quarterly report',
        sourceMeta: 'From Alice \u00b7 Version 3',
        comments: [
          { number: '1', text: 'This opening works well \u2014 keep the direct address.', deletable: true, edit: {} },
          { number: '2', text: 'The middle section repeats itself.', deletable: true, edit: {} },
          { number: '3', badge: { text: 'Shared', variant: 'success' }, text: 'Please check the closing numbers.', deletable: true }
        ],
        actions: { share: { enabled: true } }
      });
      writing.style.maxHeight = '44rem';
      var editing = Signal.reviewPane({
        labels: labels,
        count: '2 comments',
        sourceTitle: 'Quarterly report',
        comments: [
          { number: '1', editing: { value: 'This opening works well — keep the direct address.' }, edit: {} },
          { number: '2', text: 'The middle section repeats itself.', deletable: true, edit: {} }
        ]
      });
      editing.style.maxHeight = '44rem';
      var swiped = Signal.reviewPane({
        labels: labels,
        count: '1 comment',
        comments: [{ number: '4', text: 'Maybe soften this sentence.', deletable: true }]
      });
      var swipeRow = swiped.children[1].children[0];
      swipeRow.children[0].style.opacity = '1';
      var swipeTile = swipeRow.children[1];
      swipeTile.style.transform = 'translateX(-28%)';
      swipeTile.style.position = 'relative';
      var received = Signal.reviewPane({
        labels: { heading: 'REVIEW FROM ALICE', cancel: 'Cancel', save: 'Save', clone: 'Clone to address feedback' },
        count: '2 unresolved',
        sourceTitle: '3 comments',
        sourceMeta: 'Verified key a1b2c3d4 \u00b7 bound to version 3 \u00b7 comments are not edits',
        comments: [
          { number: '1', text: 'This opening works well \u2014 keep the direct address.', decision: { state: 'unresolved' } },
          { number: '2', text: 'The middle section repeats itself.', decision: { state: 'unresolved' } },
          { number: '3', text: 'Please check the closing numbers.', decision: { state: 'acknowledged', label: 'Acknowledged' } }
        ],
        message: 'Comments are shown on your current editable draft.',
        actions: { viewToggle: { text: 'Show the exact reviewed version' } }
      });
      received.style.maxHeight = '44rem';
      return Signal.node('div', { className: 'stack', content: [
        paneVariant('Your review \u2014 numbered comments; hover Comment opens the same on-page box as an authored edit. Edit reopens one in the comment dialog (Save or Cancel). A shared comment can no longer be edited. Nothing is sent until \u201cShare comments\u201d.', writing),
        paneVariant('Editing in place — Edit swaps the comment for the dialog, right in the list', editing),
        paneVariant('Swipe a comment left to delete it', swiped),
        paneVariant('Received review \u2014 the same comments, exactly as the sender sees them; the receiver decides each with Address or Acknowledge', received)
      ] });
    },
    composer: function () {
      var labels = { dropFiles: 'Drop files to add them to this document', manageSources: 'Add source', keptSources: 'Sources for this conversation', inputPlaceholder: 'Ask for any change — or just talk about the document.', mic: 'Start dictation', send: 'Send', openaiMode: 'Model', modelSettings: 'Model settings', context: 'Context' };
      function make(model, thinking, activity, modelPreparation, submissionBlocked, capabilities) {
        return Signal.composer({
          labels: labels,
          data: {
            capabilities: capabilities,
            draft: 'Make the summary friendlier', disabled: false, busy: Boolean(activity && activity.active), activity: activity || { active: false, label: '' },
            submissionBlocked: Boolean(submissionBlocked),
            capabilityNote: 'Document context read',
            modelPreparation: modelPreparation || { visible: false, status: '', actionVisible: false, actionDisabled: false },
            model: model,
            thinking: thinking,
            dictation: { available: true, recording: false, preparing: false },
            sources: [
              { id: 'briefing', name: 'briefing.pdf', kind: 'document', lane: 'context', available: true },
              { id: 'research', name: 'Research', kind: 'folder', lane: 'context', available: true },
            ]
          },
          callbacks: { onAddSource: function () {}, onRemoveSource: function () {}, onPrepareModel: function () {} }
        }).element;
      }
      return labelledVariants([
        { label: 'Conversation without attached context or file drop', control: make({ value: 'gemini', options: [{ value: 'gemini', label: 'Gemini' }], disabled: false }, { value: '', options: [], disabled: false }, null, null, false, { context: false, fileDrop: false }) },
        { label: 'Submission blocked; model and effort repair remain available', control: make({ value: 'retired', options: [{ value: 'retired', label: 'Retired model · unavailable', disabled: true }, { value: 'sol', label: 'GPT 5.6-Sol' }], disabled: false }, { value: 'medium', options: [{ value: 'medium', label: 'Medium' }, { value: 'high', label: 'High' }], disabled: false }, null, null, true) },
        { label: 'Grok model settings and attached context', control: make({ value: 'grok', options: [{ value: 'grok', label: 'Grok 4.7' }], disabled: true }, { value: 'high', options: [{ value: 'high', label: 'High' }], disabled: false }) },
        { label: 'OpenAI active turn with model settings and attached context', control: make({ value: 'sol', options: [{ value: 'auto', label: 'Auto' }, { value: 'sol', label: 'GPT 5.6-Sol' }], disabled: false }, { value: 'high', options: [{ value: 'medium', label: 'Medium' }, { value: 'high', label: 'High' }], disabled: false }, { active: true, label: 'Generating…' }) },
        { label: 'Cold local model with component-owned Download action', control: make({ value: 'gemma', options: [{ value: 'gemma', label: 'Gemma 4 31B' }], disabled: true }, { value: 'medium', options: [{ value: 'medium', label: 'Medium' }], disabled: false }, null, { visible: true, status: 'Download required · 20.0 GiB', actionVisible: true, actionDisabled: false }) }
      ], { captionBelow: true });
    },
    chatPane: function () {
      function msg(role, text, pending) {
        var el = Signal.node('div', { className: 'msg ' + role + (pending ? ' pending' : '') });
        if (!pending && typeof window !== 'undefined' && window.PapyrusMarkdown && typeof window.PapyrusMarkdown.renderMarkdown === 'function') {
          el.classList.add('md');
          el.replaceChildren(window.PapyrusMarkdown.renderMarkdown(document, text));
        } else {
          el.textContent = text;
        }
        return el;
      }
      var labels = { heading: 'DIALOG', editing: 'Editing', comments: 'Comments', readerView: 'Recipient view', moreBelow: 'New messages', send: 'Send' };
      var commentsChecked = true;
      var editingChecked = true;
      // REQ-PAP-385 (issue #1484): Recipient view after Comments, counting open parts.
      var readerViewChecked = true;
      var libraryConversation = false;
      var selfStyled = { text: 'Self-styled', action: { label: 'Use the “plain” design', symbol: 'palette', onClick: function () {
        selfStyled = null;
        configurePane();
      } } };
      function configurePane() {
        Signal.chatPane.configure(pane, {
          labels: Object.assign({}, labels, { heading: libraryConversation ? 'Library chat' : labels.heading }), selfStyled: libraryConversation ? null : selfStyled,
          // REQ-PAP-380 (issue #1482): Editing sits beside Comments for a document.
          editing: { visible: !libraryConversation, enabled: true, checked: editingChecked, onChange: setEditing },
          comments: { visible: !libraryConversation, enabled: true, checked: commentsChecked, onChange: setComments },
          readerView: { visible: !libraryConversation, enabled: true, checked: readerViewChecked, count: '3 parts open to recipients', onChange: setReaderView },
          // REQ-PAP-356 / DET-PAP-349 (issue #1462): the Library chat alone can be deleted to start over.
          action: libraryConversation ? { label: 'Delete chat', symbol: 'delete', onClick: function () { window.alert('The Library chat would be deleted after confirmation.'); } } : null
        });
      }
      function setEditing(checked) {
        editingChecked = checked;
        configurePane();
      }
      function setComments(checked) {
        commentsChecked = checked;
        configurePane();
      }
      function setReaderView(checked) {
        readerViewChecked = checked;
        configurePane();
      }
      var sampleListing = {
        function: 'writing',
        catalogue_loading: false,
        providers: [
          {
            provider: 'openai',
            name: 'OpenAI',
            runs: 'online',
            models: [{
              ref: 'openai/auto',
              provider: 'openai',
              label: 'OpenAI',
              description: 'Chooses GPT 5.6-Luna, Terra or Sol automatically.',
              automatic: true,
              capabilities: { files: true, web_search: true },
              thinking: null,
              routes: [
                { mode: 'luna', label: 'GPT 5.6-Luna', efforts: ['low', 'medium'] },
                { mode: 'sol', label: 'GPT 5.6-Sol', efforts: ['medium', 'high'] }
              ],
              status: 'ready'
            }]
          },
          {
            provider: 'papyrus',
            name: 'Papyrus local',
            runs: 'this_computer',
            models: [{
              ref: 'mistralrs/gemma',
              provider: 'mistralrs',
              label: 'Gemma 4 31B',
              description: 'Runs locally on this computer.',
              automatic: false,
              capabilities: { files: false, web_search: false },
              thinking: { levels: ['low', 'high'] },
              routes: null,
              status: 'ready'
            }]
          }
        ]
      };
      var composerCtrl = Signal.composer({
        labels: { send: 'Send', inputPlaceholder: 'Ask for any change — or just talk about the document.', context: 'Context' },
        data: {
          draft: 'Make the summary friendlier', disabled: false, busy: true, activity: { active: true, label: 'Generating…' },
          capabilityNote: 'Document context read', sources: [],
          modelPreparation: { visible: false, status: '', actionVisible: false, actionDisabled: false },
          dictation: { available: false, recording: false, preparing: false }
        }
      });
      var dialogChoice = { model: 'openai/auto', route: 'sol', thinking: 'high' };
      var dialogPicker = Signal.modelPicker({
        function: 'writing',
        listing: sampleListing,
        choice: dialogChoice,
        layout: 'dialog'
      }, {
        choose: function (next) { dialogChoice = next; }
      });
      composerCtrl.modelSlot.appendChild(dialogPicker.element);
      var pane = Signal.chatPane({
        labels: labels,
        selfStyled: selfStyled,
        editing: { enabled: true, checked: true, onChange: setEditing },
        comments: { enabled: true, checked: true, onChange: setComments },
        readerView: { visible: true, enabled: true, checked: true, count: '3 parts open to recipients', onChange: setReaderView },
        followHint: true,
        log: [
          msg('user', 'Please tighten the opening paragraph:\n\n- Lead with **key findings**\n- Keep `summary` concise'),
          msg('assistant', 'Done — the opening now leads with the result and drops the throat-clearing sentence.'),
          msg('user', 'Add a short summary at the end.'),
          msg('assistant', 'Preparing…', true)
        ],
        composer: composerCtrl
      });
      pane.style.maxHeight = '40rem';
      return Signal.node('div', { className: 'stack', content: [
        Signal.button({ text: 'Switch document / Library conversation', onClick: function () { libraryConversation = !libraryConversation; configurePane(); } }),
        pane
      ] });
    },
    questionPrompt: function () {
      var questions = [
        {
          id: 'tone',
          header: 'Tone',
          question: 'Which tone fits your invitation best?',
          multi_select: false,
          options: [
            { label: 'Warm and informal', description: 'Friendly wording for close friends and family.', recommended: true },
            { label: 'Formal and classic', description: 'Traditional phrasing suitable for printed cards.' }
          ]
        },
        {
          id: 'sections',
          header: 'Details',
          question: 'Which sections should be included?',
          multi_select: true,
          options: [
            { label: 'Date, time, and venue' },
            { label: 'RSVP card' },
            { label: 'Directions and parking' }
          ]
        }
      ];
      var statusNote = Signal.node('p', { className: 'caption', content: 'Answer step by step, enter your own text under Other, or skip.' });
      var summaryHost = Signal.node('div', { className: 'stack' });
      var promptCtrl = Signal.questionPrompt({
        questions: questions,
        onSubmit: function (answers) {
          statusNote.textContent = 'Submitted ' + answers.length + ' answer(s).';
          if (window.PapyrusChatQuestions) {
            var model = window.PapyrusChatQuestions.projectSummary({
              outcome: 'answered',
              questions: questions.map(function (q, index) {
                var a = answers[index] || {};
                return { id: q.id, header: q.header, question: q.question, multi_select: q.multi_select, selected: a.selected || [], other: a.other || null, skipped: Boolean(a.skipped) };
              })
            });
            summaryHost.replaceChildren(window.PapyrusChatQuestions.renderSummary(model, { Signal: Signal }));
          }
        },
        onSkipAll: function () {
          statusNote.textContent = 'Skipped — agent will choose sensible defaults.';
        }
      });
      if (window.PapyrusChatQuestions) {
        var settledModel = window.PapyrusChatQuestions.projectSummary({
          outcome: 'answered',
          questions: [
            { id: 'tone', header: 'Tone', question: 'Which tone fits your invitation best?', multi_select: false, selected: ['Warm and informal'], other: null, skipped: false },
            { id: 'sections', header: 'Details', question: 'Which sections should be included?', multi_select: true, selected: ['Date, time, and venue', 'RSVP card'], other: 'Dress code note', skipped: false }
          ]
        });
        summaryHost.appendChild(window.PapyrusChatQuestions.renderSummary(settledModel, { Signal: Signal }));
      }
      return Signal.node('div', { className: 'stack', content: [
        promptCtrl.element,
        statusNote,
        summaryHost
      ] });
    },
    modelPicker: function () {
      var listing = {
        function: 'writing',
        catalogue_loading: false,
        providers: [
          {
            provider: 'openai',
            name: 'OpenAI',
            runs: 'online',
            models: [{
              ref: 'openai/auto',
              provider: 'openai',
              label: 'OpenAI',
              description: 'Routes automatically across GPT 5.6 models.',
              automatic: true,
              capabilities: { files: true, web_search: true },
              thinking: null,
              routes: [
                { mode: 'luna', label: 'GPT 5.6-Luna', efforts: ['low', 'medium'] },
                { mode: 'sol', label: 'GPT 5.6-Sol', efforts: ['medium', 'high'] }
              ],
              status: 'ready'
            }]
          },
          {
            provider: 'xai',
            name: 'xAI Grok',
            runs: 'online',
            models: [{
              ref: 'xai/grok-4.7',
              provider: 'xai',
              label: 'Grok 4.7',
              description: 'Single-model provider with no separate thinking selector.',
              automatic: false,
              capabilities: { files: false, web_search: true },
              thinking: null,
              routes: null,
              status: 'ready'
            }]
          },
          {
            provider: 'anthropic',
            name: 'Anthropic Claude',
            runs: 'online',
            models: [{
              ref: 'anthropic/auto',
              provider: 'anthropic',
              label: 'Anthropic Claude',
              description: 'Needs an API key before sending.',
              automatic: true,
              capabilities: { files: true, web_search: true },
              thinking: null,
              routes: null,
              status: 'needs_key',
              status_detail: { provider: 'anthropic' }
            }]
          },
          {
            provider: 'papyrus',
            name: 'Papyrus local',
            runs: 'this_computer',
            models: [{
              ref: 'mistralrs/gemma',
              provider: 'mistralrs',
              label: 'Gemma 4 31B',
              description: 'Runs privately on this computer.',
              automatic: false,
              capabilities: { files: false, web_search: false },
              thinking: { levels: ['low', 'high'] },
              routes: null,
              status: 'download',
              status_detail: { bytes: 19327352832 }
            }]
          }
        ]
      };
      var status = Signal.node('small', { className: 'caption', text: 'Select a provider, model, or thinking level.' });
      function demo(title, initial, allowNone) {
        var current = initial.choice;
        var ctrl = Signal.modelPicker({
          function: initial.function || 'writing',
          listing: listing,
          choice: current,
          allowNone: Boolean(allowNone),
          layout: initial.layout || 'settings'
        }, {
          choose: function (next) {
            current = next;
            status.textContent = next ? 'Chosen: ' + next.model + (next.route ? ' · ' + next.route : '') + (next.thinking ? ' · ' + next.thinking : '') : 'Chosen: None';
          },
          fix: function (row) {
            status.textContent = 'Repair action requested for ' + row.label + ' (' + row.status + ')';
          }
        });
        return Signal.node('div', { className: 'stack', content: [Signal.node('small', { className: 'caption', text: title }), ctrl.element] });
      }
      return Signal.node('div', { className: 'stack', content: [
        demo('Dialog strip (routed model with Thinking)', { layout: 'dialog', choice: { model: 'openai/auto', route: 'sol', thinking: 'high' } }),
        demo('Settings cascade (single-model provider, Thinking hidden)', { layout: 'settings', choice: { model: 'xai/grok-4.7' } }),
        demo('Settings cascade (optional None)', { layout: 'settings', choice: null }, true),
        demo('Unavailable saved choice (no silent substitution)', { layout: 'settings', choice: { model: 'gemini/retired-pro' } }),
        status
      ] });
    },
    folderMark: function () {
      return labelledVariants([
        { label: 'Populated folder', control: Signal.folderMark({ count: 3 }) },
        { label: 'Empty folder', control: Signal.folderMark({ count: 0 }) }
      ]);
    },
    folderCreate: function () {
      return labelledVariants([
        { label: 'In Experiments', control: Signal.folderCreate({ name: 'Experiments' }) },
        { label: 'Level 5 — folder create disabled', control: Signal.folderCreate({ name: 'Probes', canCreateFolder: false }) }
      ]);
    },
    // Issue #1487: the Move destination chooser over a five-level library.
    folderPicker: function () {
      var folders = [{ id: 'library', parentId: null, name: 'Library', eligible: true }];
      var chain = ['Facharzttraining', 'Anästhesiologie', 'Arbeitstechniken', 'Rapid Sequence Induction', 'Vertiefung'];
      chain.forEach(function (name, index) { folders.push({ id: 'level-' + (index + 1), parentId: index ? 'level-' + index : 'library', name: name, eligible: index !== 3, current: index === 3 }); });
      ['Projects', 'Reference', 'Personal'].forEach(function (name) { folders.push({ id: name.toLowerCase(), parentId: 'library', name: name, eligible: true }); });
      folders.push({ id: 'website', parentId: 'projects', name: 'Website', eligible: true });
      var picker = Signal.folderPicker({ folders: folders, recent: ['website', 'reference'] });
      var chosen = Signal.folderPicker({ folders: folders, recent: [], selected: 'website', expanded: ['projects'] });
      return labelledVariants([
        { label: 'Browse: Recent, the tree open to the current folder (level 4)', control: picker },
        { label: 'Selected destination', control: chosen }
      ]);
    },
    headerBar: function () {
      function variant(label, control) {
        // Issue #1409: the rail Header Bar is a transparent title row on the frame.
        return Signal.node('div', { className: 'stack', content: [
          Signal.node('small', { className: 'caption', text: label }),
          Signal.node('div', { className: 'app-frame', content: [control] })
        ] });
      }
      var labels = { switchDocument: 'Switch document', undo: 'Undo', redo: 'Redo', clone: 'Clone', createVersion: 'Create a signed version', email: 'Send by email', download: 'Download', outgoingQueue: 'Outgoing', share: 'Share this document', communications: 'Communications', peers: 'Communications', people: 'People and identities', print: 'Print', design: 'Style', designs: 'Designs', providerKeys: 'Provider keys', plugins: 'Agent Plugins', firstOpen: 'Play the introduction again', language: 'Language', mode: 'Light or dark', chatToggle: 'Dialog', dropImport: 'Drop an HTML file to import or verify' };
      // REQ-PAP-228 / DET-PAP-268: relevance comes from workspace composition,
      // while every workspace retains one shared Header Bar owner and API.
      // REQ-PAP-367 (issue #1191): every workspace Header Bar is in rail mode —
      // the rail owns the brand and navigation; Workspaces opens it when compact.
      function workspaceHeader(options) {
        return Signal.headerBar(Object.assign({
          labels: Object.assign({}, labels, { library: 'Library', tools: 'Library workspace' }),
          rail: true, brand: false, railMenu: { label: 'Workspaces', attention: true, expanded: false },
          brandSrc: 'logo/papyrus-mark.svg', twoRow: false, documentIdentityVisible: false,
          designs: { visible: false }, designSelect: { visible: false }, history: { visible: false }, actions: {},
          share: { visible: false }, people: { visible: false }, peers: { visible: false }, outgoingQueue: { visible: false },
          providerKeys: { visible: false }, plugins: { visible: false }, firstOpen: { visible: false }, language: { visible: false }, mode: { visible: false },
          settings: { visible: true, tooltip: true }, chatToggle: { visible: true, compactOnly: false, label: 'Dialog', tooltip: true }
        }, options));
      }
      function designHeader(state) {
        var busy = state === 'busy';
        return workspaceHeader({
          workspaceIdentity: Signal.actionGroup({ actions: [
            Signal.editableLabel({ tagName: 'h1', text: 'Style', readOnly: true, typography: 'lead', attributes: { id: 'design-workspace-title' } }),
            Signal.badge({ text: '2 modified', variant: 'caution' })
          ] }),
          viewActions: Signal.actionGroup({ actions: [
            Signal.iconButton({ symbol: 'undo', label: 'Undo', variant: 'quiet', tooltip: true, disabled: busy, attributes: { id: 'design-workspace-undo' } }),
            Signal.iconButton({ symbol: 'redo', label: 'Redo', variant: 'quiet', tooltip: true, disabled: true, attributes: { id: 'design-workspace-redo' } }),
            // Issue #1409: Cancel and Checkmark keep the title row on one line.
            Signal.iconButton({ symbol: 'close', label: 'Discard all', variant: 'quiet', tooltip: true, disabled: busy, attributes: { id: 'design-workspace-discard' } }),
            Signal.iconButton({ symbol: 'check', label: 'Save all with new version', variant: 'primary', tooltip: true, disabled: busy, attributes: { id: 'design-workspace-save' } })
          ] }),
          attributes: state === 'busy' ? { 'data-header-working': '' } : { 'data-workspace-header-specimen': 'designs' }
        });
      }
      function populate(header, withDesign) {
        var design = null, language = null;
        (function walk(node) { (node.children ? Array.from(node.children) : []).forEach(function (child) { if (child.id === 'design') design = child; if (child.id === 'language') language = child; walk(child); }); })(header);
        if (!design.children.length) [['Serif article', 'serif', true], ['Plain notes', 'plain', false]].forEach(function (row) {
          var option = document.createElement('option'); option.textContent = row[0]; option.value = row[1]; option.selected = row[2]; design.appendChild(option);
        });
        // A rail-mode Header Bar has no language picker (issue #1191).
        if (language) [['English', 'en'], ['Deutsch', 'de'], ['Français', 'fr']].forEach(function (row) {
          var option = document.createElement('option'); option.textContent = row[0]; option.value = row[1]; option.dataset.flag = row[1]; option.selected = row[1] === 'en'; language.appendChild(option);
        });
        if (!withDesign) design.hidden = true;
        PapyrusSelect.enhanceSelect(design, { underline: true });
        if (language && !language.hidden) PapyrusSelect.enhanceSelect(language, { underline: true, align: 'right' });
        return header;
      }
      return Signal.node('div', { className: 'constructor-variant-list', content: [
        variant('Document workspace', populate(workspaceHeader({
          workspaceIdentity: Signal.workspaceSwitcher({ entries: [{ documentId: 'launch', title: 'Launch brief', version: { text: 'Version 3' }, readOnly: true }], activeDocumentId: 'launch' }),
          viewActions: Signal.iconButton({ symbol: 'hub', label: 'Show references', attributes: { id: 'reference-toggle' } }),
          overflowActions: { label: 'More document actions' },
          designs: { visible: true, enabled: true },
          designSelect: { visible: true, enabled: true }, history: { visible: true, undo: { enabled: true }, redo: { enabled: false } },
          actions: { clone: { visible: true }, createVersion: { visible: true }, email: { visible: true }, download: { visible: true }, print: { visible: true } },
          share: { visible: true }, people: { visible: true }, peopleName: 'Personal', peers: { visible: true },
          attributes: { 'data-workspace-header-specimen': 'document' }
        }), true)),
        // REQ-PAP-416 (issue #1697): an identity that may offer documents also sees Offer in the Store.
        variant('Document workspace — an identity that may offer in the Store', populate(workspaceHeader({
          workspaceIdentity: Signal.workspaceSwitcher({ entries: [{ documentId: 'invoice', title: 'Invoice that matches the offer', version: { text: 'Version 2' }, readOnly: true }], activeDocumentId: 'invoice' }),
          overflowActions: { label: 'More document actions' },
          designs: { visible: true, enabled: true },
          designSelect: { visible: true, enabled: true }, history: { visible: true, undo: { enabled: true }, redo: { enabled: false } },
          actions: { clone: { visible: true }, createVersion: { visible: true }, email: { visible: true }, download: { visible: true }, print: { visible: true }, offerInStore: { visible: true, tooltip: true } },
          share: { visible: true },
          attributes: { 'data-store-header-specimen': 'document' }
        }), true)),
        variant('Library workspace', populate(workspaceHeader({
          workspaceIdentity: Signal.editableLabel({ tagName: 'h1', text: 'Library', readOnly: true, typography: 'lead', attributes: { id: 'specimen-library-workspace-title' } }),
          toolsPresentation: 'inline',
          tools: [Signal.fieldGroup({ control: Signal.field({ type: 'search', label: 'Search document text', placeholder: 'Search document text' }) }), Signal.switchControl({ label: 'All identities', checked: false })],
          attributes: { 'data-workspace-header-specimen': 'library' }
        }), false)),
        variant('Style workspace', populate(designHeader(), false)),
        // REQ-PAP-368 (issue #1191): the Settings workspace names itself only.
        variant('Settings workspace', populate(workspaceHeader({
          workspaceIdentity: Signal.editableLabel({ tagName: 'h1', text: 'Settings', readOnly: true, typography: 'lead', attributes: { id: 'specimen-settings-workspace-title' } }),
          chatToggle: { visible: false },
          attributes: { 'data-workspace-header-specimen': 'settings' }
        }), false)),
        variant('Secondary workspace tools — compatibility composition', populate(workspaceHeader({
          tools: [Signal.fieldGroup({ control: Signal.field({ type: 'search', label: 'Search', placeholder: 'Search' }) }), Signal.switchControl({ label: 'Scope', checked: false })]
        }), false)),
        variant('Workspace return — shared tooltip above Header Bar chrome', populate(Signal.headerBar({labels:labels,title:'Launch brief',brandSrc:'logo/papyrus-mark.svg',designs:{visible:false},designSelect:{visible:false},share:{visible:false},people:{visible:false},peers:{visible:false},providerKeys:{visible:false},plugins:{visible:false},firstOpen:{visible:false},language:{visible:false},mode:{visible:false},chatToggle:{visible:false},viewActions:Signal.iconButton({symbol:'description',label:'Return to document',tooltip:true})}),false)),
        variant('Graph navigation — relevant icon actions in the Header Bar', populate(Signal.headerBar({labels:labels,title:'Launch brief',brandSrc:'logo/papyrus-mark.svg',designs:{visible:false},designSelect:{visible:false},share:{visible:false},people:{visible:false},peers:{visible:false},providerKeys:{visible:false},plugins:{visible:false},firstOpen:{visible:false},language:{visible:false},mode:{visible:false},chatToggle:{visible:false},viewActions:Signal.actionGroup({actions:['hub','remove','add','center_focus_strong','warning'].map(symbol=>Signal.iconButton({symbol,label:symbol}))})}),false)),
        variant('Document zoom — Reference Graph toggle and zoom controls in viewActions', populate(Signal.headerBar({labels:labels,title:'Launch brief',brandSrc:'logo/papyrus-mark.svg',designs:{visible:false},designSelect:{visible:false},share:{visible:false},people:{visible:false},peers:{visible:false},providerKeys:{visible:false},plugins:{visible:false},firstOpen:{visible:false},language:{visible:false},mode:{visible:false},chatToggle:{visible:false},viewActions:Signal.actionGroup({actions:[Signal.iconButton({symbol:'hub',label:'References'}),Signal.actionGroup({actions:[Signal.iconButton({symbol:'remove',label:'Zoom out'}),Signal.actionMenu({label:'Zoom level: 100%',triggerText:'100%',items:[{id:'50',label:'50%',checked:false},{id:'75',label:'75%',checked:false},{id:'100',label:'100% (Actual size)',checked:true},{id:'125',label:'125%',checked:false},{id:'150',label:'150%',checked:false},{id:'200',label:'200%',checked:false}]}),Signal.iconButton({symbol:'add',label:'Zoom in'}),Signal.iconButton({symbol:'replay',label:'Reset zoom (100%)',disabled:true})]})]})}),false)),
        variant('Consolidated Settings — preferences and integrations behind one control', populate(Signal.headerBar({
          labels: labels, title: 'Quarterly report', peopleName: 'Personal', brandSrc: 'logo/papyrus-mark.svg', twoRow: true,
          settings: { visible: true }, providerKeys: { visible: false }, plugins: { visible: false }, firstOpen: { visible: false }, mode: { visible: false }, language: { visible: false },
          designSelect: { visible: true, enabled: true }
        }), true)),
        variant('Retained document design — non-first selection survives reconstruction', populate(Signal.headerBar({
          labels: labels, title: 'Research notes', brandSrc: 'logo/papyrus-mark.svg',
          designSelect: { visible: true, enabled: true, value: 'plain', options: [
            { value: 'serif', label: 'Serif article', title: 'Editorial layout' },
            { value: 'plain', label: 'Plain notes', title: 'Focused notes' }
          ] }
        }), true)),
        variant('Current shape (reference) — every control top-level', populate(Signal.headerBar({
          labels: labels, title: 'Quarterly report', peopleName: 'Personal', brandSrc: 'logo/papyrus-mark.svg',
          versionBadge: { text: 'Version 3' },
          history: { visible: true, undo: { enabled: true }, redo: { enabled: false } },
          sharing: { newCount: 2, attentionCount: 0 },
          actions: { clone: { visible: true }, email: { visible: true }, download: { visible: true }, print: { visible: true } },
          designSelect: { visible: true, enabled: true }
        }), true)),
        variant('Option A (chosen) — identity row with the full title and version; everything else right-aligned on row two', populate(Signal.headerBar({
          labels: labels, title: 'Quarterly report for the northern region', peopleName: 'Personal', brandSrc: 'logo/papyrus-mark.svg', twoRow: true,
          versionBadge: { text: 'Modified from version 3', variant: 'caution' },
          history: { visible: true, undo: { enabled: true }, redo: { enabled: false } },
          sharing: { newCount: 2, attentionCount: 0 },
          actions: { clone: { visible: true }, createVersion: { visible: true, label: 'Create a signed version' }, email: { visible: true }, download: { visible: true }, print: { visible: true } },
          designSelect: { visible: true, enabled: true }
        }), true)),
        variant('Document actions before Identity; Outgoing and Communications before Model', populate(Signal.headerBar({
          labels: labels, title: 'Quarterly report for the northern region', peopleName: 'Personal', brandSrc: 'logo/papyrus-mark.svg', twoRow: true,
          versionBadge: { text: 'Version 3' },
          history: { visible: true, undo: { enabled: true }, redo: { enabled: false } },
          sharing: { newCount: 2, attentionCount: 3 },
          outgoingQueue: { visible: true },
          actions: { clone: { visible: true }, createVersion: { visible: true, label: 'Create a signed version' }, email: { visible: true }, download: { visible: true }, print: { visible: true } },
          designSelect: { visible: true, enabled: true }
        }), true)),
        variant('Option B — grouped menus (document actions beside the title, settings trailing), full document name', (function () {
          var grouped = populate(Signal.headerBar({
            labels: labels, title: 'Quarterly report for the northern region', peopleName: 'Personal', brandSrc: 'logo/papyrus-mark.svg',
            versionBadge: { text: 'Version 3' },
            history: { visible: true, undo: { enabled: true }, redo: { enabled: false } },
            sharing: { newCount: 2, attentionCount: 0 },
            designSelect: { visible: true, enabled: true },
            providerKeys: { visible: false }, plugins: { visible: false },
            documentMenu: { label: 'Document actions', items: [
              { symbol: 'content_copy', label: 'Clone' },
              { symbol: 'mail', label: 'Send by email' },
              { symbol: 'download', label: 'Download' },
              { symbol: 'print', label: 'Print' }
            ] },
            systemMenu: { label: 'Settings', items: [
              { symbol: 'folder', label: 'Storage and recovery' },
              { symbol: 'key', label: 'Provider keys' },
              { symbol: 'extension', label: 'Agent Plugins' },
              { symbol: 'dark_mode', label: 'Light or dark' }
            ] }
          }), true);
          return grouped;
        })()),
        variant('Working — conversation navigation stays available to reach Stop', populate(Signal.headerBar({
          labels: labels, title: 'Quarterly report', peopleName: 'Personal', brandSrc: 'logo/papyrus-mark.svg',
          twoRow: true, locked: true, attributes: { 'data-header-working': '' },
          chatToggle: { visible: true, onClick: function () { this.title = 'Conversation navigation remains available'; } },
          actions: { clone: { visible: true }, print: { visible: true } },
          designSelect: { visible: true, enabled: true }
        }), true)),
        variant('No document open — Designs icon remains the entry', populate(Signal.headerBar({
          labels: labels, title: '', peopleName: 'Personal', brandSrc: 'logo/papyrus-mark.svg',
          documentIdentityVisible: false,
          designs: { visible: true, enabled: true },
          designSelect: { visible: true, enabled: false }
        }), false)),
        variant('Designs working — lifecycle controls guarded, conversation remains available', populate(designHeader('busy'), false)),
        variant('Designs disabled', populate(Signal.headerBar({
          labels: labels, title: 'Quarterly report', peopleName: 'Personal', brandSrc: 'logo/papyrus-mark.svg',
          designs: { visible: true, enabled: false },
          designSelect: { visible: true, enabled: true }
        }), true))
      ] });
    },
    pageHeader: function () {
      var view = Signal.field({ tagName: 'select', label: 'View', attributes: { id: 'page-header-view-demo' } });
      ['All', 'Foundations', 'Components', 'Graphics'].forEach(function (section) {
        var option = document.createElement('option');
        option.value = section.toLowerCase();
        option.textContent = section;
        view.appendChild(option);
      });
      return labelledVariants([
        { label: 'Clean workspace', control: Signal.pageHeader({
          heading: Signal.node('h1', { text: 'Design workspace' }),
          extra: Signal.fieldGroup({ label: 'View', labelFor: 'page-header-view-demo', control: view }),
          actions: Signal.actionGroup({ actions: [Signal.button({ text: 'Close' })] })
        }) },
        { label: 'Dirty with count', control: Signal.pageHeader({
          heading: Signal.node('h1', { text: 'Design workspace' }),
          badge: Signal.badge({ text: '2 modified styles', variant: 'outline' }),
          actions: Signal.actionGroup({ actions: [
            Signal.button({ text: 'Discard all' }),
            Signal.button({ text: 'Save all with new version', variant: 'primary' })
          ] })
        }) }
      ], { captionBelow: true });
    },
    footerBar: function () {
      function variant(label, control) {
        return Signal.node('div', { className: 'stack', content: [
          Signal.node('small', { className: 'caption', text: label }),
          control
        ] });
      }
      return Signal.node('div', { className: 'constructor-variant-list', content: [
        variant('Ready', Signal.footerBar({ status: 'Ready.', version: '0.4.2', versionLabel: 'Running Papyrus 0.4.2' })),
        variant('Working', Signal.footerBar({ status: 'Saving…', version: '0.4.2', versionLabel: 'Running Papyrus 0.4.2' })),
        variant('Live connection', Signal.footerBar({ status: 'Connected', live: true, version: '0.4.2', versionLabel: 'Running Papyrus 0.4.2' })),
        variant('Error', Signal.footerBar({ status: 'Delivery failed. The recipient could not be reached.', error: true, version: '0.4.2', versionLabel: 'Running Papyrus 0.4.2' })),
        variant('Before the version is known', Signal.footerBar({ status: 'Ready.' }))
      ] });
    },
    progress: function () { return Signal.progress({ label: 'Generating…' }); },
    field: function () { return labelledVariants([
      { label: 'Standard', control: Signal.field({ label: 'Document title', value: 'Quarterly report' }) },
      // REQ-PAP-387 (issue #1486): the composer's borderless entry surface.
      { label: 'Integrated', control: Signal.field({ tagName: 'textarea', variant: 'integrated', label: 'Comment', placeholder: 'What should change here?', rows: 3 }) }
    ]); },
    // REQ-PAP-387 (issue #1486): the Comment button and the comment box, the
    // toolbar surface stacked around a short entry.
    commentCompose: function () {
      var panel = Signal.floatingPanel({ presentation: 'compose', role: 'dialog', attributes: { 'aria-label': 'Comment', style: 'position:relative;inset:auto' }, content: [
        Signal.field({ tagName: 'textarea', variant: 'integrated', label: 'Comment', placeholder: 'What should change here?', rows: 3 }),
        Signal.actionGroup({ actions: [Signal.button({ text: 'Cancel', variant: 'toolbar', leadingSymbol: 'close' }), Signal.button({ text: 'Send', variant: 'toolbar', leadingSymbol: 'check' })] })
      ] });
      var button = Signal.floatingPanel({ presentation: 'toolbar', role: 'toolbar', attributes: { 'aria-label': 'Comment', style: 'position:relative;inset:auto' }, content: Signal.button({ text: 'Comment', variant: 'toolbar', leadingSymbol: 'comment' }) });
      return Signal.node('div', { className: 'stack', content: [button, panel] });
    },
    fieldGroup: function () { return Signal.fieldGroup({ label: 'Document title', control: Signal.field({ label: 'Document title', value: 'Quarterly report' }), supporting: 'Visible in the library.' }); },
    switchControl: function () { return Signal.switchControl({ label: 'Enabled', checked: true }); },
    colorPicker: function () { return Signal.colorPicker({ label: 'Accent color', value: '#165fa8' }); },
    card: function () {
      var standard=editableDemo({ value: 'Canonical Card', label: 'Card title', typography: 'lead', tagName: 'h3', displayClassName: 'card__title lead', surface: function (title) { return Signal.card({
        titleNode: title,
        badges: [Signal.badge({ text: 'Reusable', variant: 'success' }), Signal.badge({ text: 'Framed' })],
        control: Signal.switchControl({ label: 'Enabled', checked: true }),
        supporting: 'One title, badges, optional top Switch, supporting text, arbitrary content, and bottom actions.',
        content: Signal.factsGrid({ facts: [{ label: 'Slots', value: 5 }, { label: 'Layout', value: 'Wide' }] }),
        actions: [Signal.button({ text: 'Secondary' }), Signal.button({ text: 'Continue', variant: 'primary' })],
        attributes: { 'data-card-example': 'complete' }
      }); } });
      var preview=Signal.card({contentOrder:'preview',title:'Content navigation',supporting:'Media before title',content:Signal.node('div',{content:'Preview content slot'}),contextActionsVisibility:'coarse',contextActions:Signal.iconButton({symbol:'info',label:'Inspect preview'})});
      return labelledVariants([{label:'Standard information',control:standard},{label:'Preview navigation',control:preview}]);
    },
    contextLane: function () {
      const movingCard = Signal.card({title: 'Context movement', content: Signal.node('p', {text: 'Shared composer motion; reduced motion stays still.'})});
      return labelledVariants([
        {label: 'Acknowledged movement', control: Signal.node('div', {content:[movingCard, Signal.button({text:'Replay movement', onClick:()=>{const rect=movingCard.getBoundingClientRect();const motion=Signal.contextLane.animateMove(movingCard,{left:rect.left+80,top:rect.top});Promise.resolve(motion?.finished).then(()=>Signal.contextLane.markArrival(movingCard),()=>{});}})]})},
        { label: 'Parking accepting a drop', control: Signal.contextLane({
          kind: 'parking',
          description: Signal.node('p', { text: 'Drag styles down to work on them.' }),
          heading: [Signal.node('h3', { text: 'Parking' }), Signal.badge({ text: '3 styles', variant: 'info' })],
          content: Signal.card({ title: 'Plain', supporting: Signal.badge({ text: 'Version 1', variant: 'outline' }), content: Signal.node('p', { className: 'caption', text: 'Parked miniature' }) }),
          dropActive: true
        }) },
        { label: 'Working', control: Signal.contextLane({
          kind: 'working',
          heading: [Signal.node('h3', { text: 'Working' }), Signal.badge({ text: '0 styles', variant: 'outline' })],
          content: Signal.node('p', { className: 'caption', text: 'Move a style here to compare appearances.' })
        }) }
      ], { captionBelow: true });
    },
    factsGrid: function () {
      return labelledVariants([
        { label: 'Default', control: Signal.factsGrid({ facts: [{ label: 'Tools', value: 4 }, { label: 'Failures', value: 0 }] }) },
        { label: 'Compact', control: Signal.factsGrid({ density: 'compact', facts: [{ label: 'Initiated', value: '25 Aug, 09:00' }, { label: 'Last try', value: '25 Aug, 09:01' }, { label: 'Tries', value: '3' }, { label: 'Next try', value: 'in 14 seconds' }] }) }
      ], { captionBelow: true });
    },
    statBar: function () {
      return Signal.node('div', { className: 'stat-viz', content: [
        Signal.statBar({
          title: 'Token mix',
          meta: '1.77M total across 148 calls',
          label: 'Token breakdown by category',
          segments: [
            { label: 'Input', value: 412840, tone: 'input', valueText: '412.8k' },
            { label: 'Thinking', value: 89120, tone: 'thinking', valueText: '89.1k' },
            { label: 'Cache', value: 1204500, tone: 'cache', valueText: '1.2M' },
            { label: 'Output', value: 64310, tone: 'output', valueText: '64.3k' }
          ]
        }),
        Signal.statBar({
          title: 'file_read',
          meta: '84 calls',
          scaleTotal: 100,
          compact: true,
          segments: [
            { label: 'Via code mode', value: 62, tone: 'code-mode', valueText: '62' },
            { label: 'Direct', value: 22, tone: 'direct', valueText: '22' }
          ]
        })
      ] });
    },
    codeBlock: function () {
      return Signal.node('div', { className: 'stack', content: [
        Signal.codeBlock({
          language: 'python',
          highlightLine: 3,
          label: 'Python script example',
          code: 'import json\noutline = get_outline()\ndelta = 1 / 0  # runtime error\nprint(json.dumps({"sections": len(outline)}))'
        }),
        Signal.codeBlock({
          language: 'json',
          label: 'Returned value example',
          code: '{"transactions": 2000, "edits": 2, "ok": true}'
        })
      ] });
    },
    list: function () {
      var status = Signal.node('p', { className: 'caption list-drop-demo__status', text: 'Drag a document handle to reorder, to the folder, or to the path.', attributes: { role: 'status' } });
      function documentTile(title, detail) { return Signal.listTile({ title: title, detail: detail, composite: true }); }
      function swipeAction(text, variant) { return Signal.button({ text: text, variant: variant, onClick: function () { status.textContent = text + ' action activated'; } }); }
      var first = Signal.listItem({ id: 'one', leading: Signal.materialIcon({ symbol: 'description' }), tile: documentTile('Quarterly report', 'Edited today'), leadingActions: swipeAction('Pin', 'primary'), trailingActions: swipeAction('Archive', 'caution'), reorder: { label: 'Reorder Quarterly report' } });
      var second = Signal.listItem({ id: 'two', leading: Signal.materialIcon({ symbol: 'description' }), tile: documentTile('Project notes', 'Edited yesterday'), leadingActions: swipeAction('Unarchive', 'success'), trailingActions: swipeAction('Delete', 'danger-secondary'), reorder: { label: 'Reorder Project notes' } });
      var folder = Signal.listItem({ id: 'research-folder', leading: Signal.materialIcon({ symbol: 'folder' }), dropTarget: 'folder:research', tile: Signal.listTile({ title: 'Research folder', detail: 'Accepts document drops', composite: true }) });
      var list = Signal.list({ items: [first, second, folder], attributes: { 'aria-label': 'Documents' } });
      var embeddedRecords = Signal.card({
        title: 'Embedded records',
        content: Signal.list({
          embedded: true,
          items: [
            Signal.listItem({ tile: Signal.listTile({ title: 'Project brief', detail: 'Version 3 · Today' }) }),
            Signal.listItem({ tile: Signal.listTile({ title: 'Workshop notes', detail: 'Received version 2 · 2 Aug' }) })
          ],
          attributes: { 'aria-label': 'Embedded records' }
        })
      });
      var path = Signal.button({ text: 'Document path · Research', className: 'list-drop-demo__path' });
      var controller = window.PapyrusListInteractions.create(list, {
        canDrop: function (detail) { return detail.itemId !== 'research-folder'; },
        onReorder: function (detail) { status.textContent = 'Reordered: ' + detail.order.join(', '); },
        onDrop: function (detail) { status.textContent = 'Dropped ' + detail.itemId + ' on ' + detail.targetId; }
      });
      controller.registerDropTarget(path, { id: 'path:research' });
      return Signal.node('div', { className: 'list-drop-demo', content: [path, list, embeddedRecords, status] });
    },
    listItem: function () {
      var contextualActions = Signal.actionGroup({ className: 'list-item__actions', actions: [
        Signal.iconButton({ symbol: 'description', variant: 'quiet', label: 'Open report', title: 'Open report' }),
        Signal.iconButton({ symbol: 'close', variant: 'quiet', label: 'Reject report', title: 'Reject report' })
      ] });
      return Signal.node('div', { className: 'stack', content: [
        Signal.listItem({ id: 'passive-example', tile: Signal.listTile({ title: 'Passive fact row', detail: 'No action, pointer, selection, or hover paint' }) }),
        Signal.listItem({ id: 'selected-example', tile: Signal.listTile({ title: 'Selected destination', detail: 'Persistent selection differs from hover', interactive: true, attributes: { 'aria-selected': 'true' } }) }),
        Signal.listItem({ id: 'example', leading: Signal.materialIcon({ symbol: 'description' }), tile: Signal.listTile({ title: 'Card-based item', detail: 'Swipe either way or use the handle', composite: true }), trailing: Signal.iconButton({ symbol: 'note_add', variant: 'quiet', label: 'New document' }), leadingActions: Signal.button({ text: 'Pin', variant: 'primary' }), trailingActions: Signal.button({ text: 'Archive', variant: 'caution' }), reorder: { label: 'Reorder Card-based item' } }),
        Signal.listItem({ id: 'contextual-example', tile: Signal.listTile({ title: 'Received report', status: { text: 'Verified', variant: 'success' }, detail: 'Hover or focus replaces Verified with actions' }), trailing: contextualActions, revealTrailing: true }),
        Signal.listItem({ id: 'reserved-contextual-example', tile: Signal.listTile({ title: 'Received report with readable metadata', origin: 'From Orthopädie', size: '70.3 KiB', detail: 'Version 0', signature: 'Signature Orthopädie · 4816fbf499d5b9ed4c0b590f6a2244b2ba3c51b253db81b4b18c82e1fa7394e1', status: { text: 'Verified', variant: 'success' } }), trailing: Signal.actionGroup({ className: 'list-item__actions', actions: [Signal.iconButton({ symbol: 'description', variant: 'quiet', label: 'Open received report' }), Signal.iconButton({ symbol: 'close', variant: 'quiet', label: 'Reject received report' })] }), revealTrailing: true, revealTrailingLayout: 'reserved' })
      ] });
    },
    listSection: function () {
      // The rows demonstrate the slot discipline the section exists to support:
      // name in the tile title, count in the tile status, symbol on the item.
      function folderItem(name, count) {
        return Signal.listItem({
          leading: Signal.materialIcon({ symbol: 'folder' }),
          tile: Signal.listTile({ documentRow: true, interactive: true, title: name, status: { text: String(count), variant: 'info' } })
        });
      }
      return Signal.node('div', { className: 'stack', content: [
        Signal.listSection({
          label: 'Folders', count: 3, countLabel: '3 folders',
          items: [folderItem('Experiments', 10), folderItem('Hippocrates', 2), folderItem('Software Engineering', 3)]
        }),
        Signal.listSection({
          label: 'Documents', count: 1, countLabel: '1 document',
          items: [Signal.listItem({
            leading: Signal.materialIcon({ symbol: 'description' }),
            tile: Signal.listTile({ documentRow: true, interactive: true, title: 'Forward deployed engineer', detail: 'plain · 2026-07-30' })
          })]
        }),
        Signal.listSection({
          label: 'Archive', items: [],
          empty: Signal.listEmpty({ title: 'Nothing archived', supporting: 'Archived documents appear here.' })
        })
      ] });
    },
    listTile: function () {
      function specimen() {
        return Signal.list({ items: [Signal.listItem({ tile: Signal.listTile({ title: 'Study summary', status: { text: 'Verified', variant: 'success' }, origin: 'From Alice', size: '180 KiB', detail: 'Version 1', signature: 'Signature 01A7…9F4C', composite: true, actions: [Signal.button({ text: 'Reject', variant: 'danger-secondary' }), Signal.button({ text: 'Open', variant: 'primary' })] }) })] });
      }
      return Signal.node('div', {
        className: 'list-tile-demo',
        content: [
          Signal.node('div', { className: 'list-tile-demo__sample', content: [Signal.node('span', { className: 'list-tile-demo__label', text: 'Wide' }), specimen()] }),
          Signal.node('div', { className: 'list-tile-demo__sample list-tile-demo__sample--narrow', content: [Signal.node('span', { className: 'list-tile-demo__label', text: 'Narrow' }), specimen()] }),
          Signal.node('div', { className: 'list-tile-demo__sample', content: [Signal.node('span', { className: 'list-tile-demo__label', text: 'Information' }), Signal.list({ items: [
            Signal.listItem({ tile: Signal.listTile({ title: 'Cached folder summary', detail: 'Hover or focus to inspect the explanation.', infoTooltip: 'Planning, evidence and agreed next steps. This cached explanation adds no action.' }) }),
            Signal.listItem({ tile: Signal.listTile({ title: 'Open folder', interactive: true, onClick: function () {}, infoTooltip: 'The same complete cached explanation accompanies this ordinary folder action.' }) })
          ] })] })
        ]
      });
    },
    listEmpty: function () { return Signal.list({ items: [], empty: Signal.listEmpty({ title: 'No records', supporting: 'No records are currently available.', actions: Signal.button({ text: 'Create record', variant: 'primary' }) }) }); },
    actionGroup: function () { return labelledVariants([{label:'Inline document editing',control:inlineDocumentToolbarFixture()},{label:'Inline document editing · hidden text',control:inlineRevealedFixture()},{label:'Flow / dialog',control:Signal.actionGroup({actions:[Signal.button({text:'Cancel'}),Signal.button({text:'Continue',className:'btn--primary'})]})},{label:'Continuous camera toolbar',control:Signal.actionGroup({layout:'toolbar',actions:[Signal.iconButton({symbol:'remove',label:'Toolbar Zoom out'}),Signal.iconButton({symbol:'add',label:'Toolbar Zoom in'}),Signal.iconButton({symbol:'center_focus_strong',label:'Toolbar Fit'})]})}]); },
    dialogTitlebar: function () { return Signal.dialogTitlebar({ eyebrow: 'Integrations', title: 'Agent plugins', closeLabel: 'Close example' }); },
    dialogBody: function () { return Signal.dialogBody({ inset: true, content: 'Inset free-form dialog content.' }); },
    dialogBodySections: function () { return Signal.dialogBody({ inset: true, rhythm: 'sections', content: [Signal.card({ framed: false, overflow: 'visible', title: 'First group', supporting: 'Groups in a sections body are spaced apart.' }), Signal.card({ framed: false, overflow: 'visible', title: 'Second group', supporting: 'A Select menu inside a group may open past its edge.' })] }); },
    dialogToolbar: function () { return Signal.dialogToolbar({ content: Signal.actionGroup({ actions: [Signal.button({ text: 'Send current to…', variant: 'primary' }), Signal.button({ text: 'Publish current' })] }) }); },
    dialogConfirmation: function () { return Signal.dialogConfirmation({ text: 'This change cannot be undone.' }); },
    dialogShell: function () {
      var recipientList = Signal.list({
        items: [
          Signal.listItem({ tile: Signal.listTile({ title: 'Ana Rivera', detail: 'Connected peer' }) }),
          Signal.listItem({ tile: Signal.listTile({ title: 'Jonas Keller', detail: 'Connected peer' }) })
        ],
        attributes: { 'aria-label': 'Selected recipients' }
      });
      return Signal.dialogShell({
        tagName: 'div',
        className: 'dialog-demo-persistent',
        attributes: { role: 'dialog' },

        titlebar: Signal.dialogTitlebar({
          eyebrow: 'Sharing',
          title: 'Send “Quarterly report”',
          caption: 'Review the recipients before sending.',
          closeLabel: 'Close send dialog'
        }),
        content: Signal.card({

          title: 'Recipients',
          badges: Signal.badge({ text: '2 selected', variant: 'info' }),
          supporting: 'Swipe a recipient to remove it.',
          content: recipientList,
          actions: Signal.button({ text: 'Add recipient' })
        }),
        actions: [Signal.button({ text: 'Send document', variant: 'primary' })]
      });
    },
    dialogSplitView: function () {
      var editable = Signal.editableLabel({
        text: 'Personal',
        label: 'Rename Personal',
        tooltip: 'Editable identity name.',
        onEdited: function (name) { return name; }
      });
      var identities = Signal.list({ embedded: true, items: [
        Signal.listItem({ tile: Signal.listTile({ titleNode: editable, status: { text: 'Active', variant: 'success' }, composite: true }) }),
        Signal.listItem({ tile: Signal.listTile({ title: 'Research' }), trailing: Signal.iconButton({ variant: 'quiet', symbol: 'toggle_on', label: 'Use Research' }) })
      ] });
      var settings = Signal.list({ embedded: true, items: [
        Signal.listItem({ tile: Signal.listTile({ setting: true, composite: true, title: 'Keep receiving when not active', detail: 'This identity can still receive while you use another.', control: Signal.switchControl({ label: 'Keep receiving when not active', labelClassName: 'visually-hidden' }) }) }),
        Signal.listItem({ tile: Signal.listTile({ setting: true, composite: true, title: 'Back up identity', detail: 'Keep a copy of this identity.', actions: Signal.button({ text: 'Back up' }) }) })
      ] });
      var split = Signal.dialogSplitView({
        navigationLabel: 'Identities',
        navigationTrailing: Signal.iconButton({ variant: 'quiet', symbol: 'add', label: 'New identity' }),
        navigationContent: identities,
        toolbar: Signal.actionGroup({ actions: [Signal.button({ text: 'Invite someone', variant: 'primary' }), Signal.button({ text: 'Accept invite' })] }),
        detailLabel: 'Your people',
        detailContent: Signal.list({ embedded: true, items: [Signal.listItem({ tile: Signal.listTile({ title: 'Alice', status: { text: 'Connected', variant: 'success' } }) })] }),
        settingsLabel: 'This identity',
        settingsContent: settings
      });
      return Signal.dialogShell({
        tagName: 'div',
        className: 'dialog--extra-wide dialog-split-view-specimen',
        attributes: { role: 'dialog' },
        title: 'People',
        closeLabel: 'Close People',
        content: split
      });
    },
    disclosure: function () { return Signal.disclosure({ summary: 'Installation and runtime details', summaryTrailing: Signal.badge({ text: 'Configured', variant: 'success' }), content: Signal.node('p', { text: 'Secondary details stay inside the disclosure body.' }) }); },
    floatingPanel: function () {
      var find = Signal.floatingPanel({
        presentation: 'toolbar',
        role: 'search',
        attributes: { 'aria-label': 'Find in document', style: 'position:relative;inset:auto' },
        content: [
          Signal.field({ type: 'search', label: 'Find in document', placeholder: 'Find in document', value: 'report' }),
          Signal.node('span', { className: 'caption', text: '1 of 4' }),
          Signal.actionGroup({ layout: 'context', actions: [
            Signal.iconButton({ symbol: 'keyboard_arrow_up', variant: 'quiet', label: 'Previous match' }),
            Signal.iconButton({ symbol: 'keyboard_arrow_down', variant: 'quiet', label: 'Next match' }),
            Signal.iconButton({ symbol: 'close', variant: 'quiet', label: 'Close find' })
          ] })
        ]
      });
      return Signal.node('div', { className: 'stack', content: [Signal.floatingPanel({ content: 'Delivery activity', hidden: true }), find] });
    },
    // Issue #1146: words edited in place, with the inline editing toolbar beside them.
    inlineEditable: function () {
      var toolbar=Signal.floatingPanel({presentation:'toolbar',role:'toolbar',className:'inline-edit-toolbar',attributes:{'aria-label':'Editing tools'},content:Signal.actionGroup({layout:'toolbar',actions:[
        Signal.iconButton({icon:Signal.materialIcon({symbol:'check'}),label:'Save',tooltip:true}),
        Signal.iconButton({icon:Signal.materialIcon({symbol:'close'}),label:'Cancel',tooltip:true})]})});
      toolbar.style.position='relative';toolbar.style.inset='auto';
      var text=Signal.inlineEditable({tagName:'p',text:'Okay, and the hip.',label:'Words of this turn',multiline:true});
      return Signal.node('div',{className:'stack',content:[toolbar,text]});
    },
    spotlight: function () {
      var trigger = Signal.iconButton({ symbol: 'key', label: 'AI provider keys' });
      trigger.id = 'spotlight-specimen-anchor';
      var step = Signal.spotlight({
        title: 'Add a key when you want a hosted model',
        supporting: 'Paste it here — not in Terminal, not in a settings file.',
        caption: '4 of 5',
        anchor: trigger,
        control: Signal.iconButton({ variant: 'quiet', symbol: 'close', label: 'Dismiss' }),
        actions: [
          Signal.button({ text: 'Skip', variant: 'quiet' }),
          Signal.button({ text: 'Add a key', variant: 'primary' })
        ]
      });
      return Signal.node('div', { className: 'spotlight-specimen', content: [trigger, step] });
    },
    previewSurface: function () { return Signal.previewSurface({label: "Expand example preview", content: Signal.node("div", {text: "Example preview"}), onActivate: function () {} }); },
    scrollRegion: function () {
      const items = Array.from({length:12}, (_,i) => Signal.listItem({
        tile:Signal.listTile({title:'Workspace item '+(i+1),detail:'Native scrolling inside the bounded parent'})
      }));
      const bounded = Signal.node('div', {
        attributes:{style:'display:flex;flex-direction:column;height:240px'},
        content:[
          Signal.node('p', {className:'caption',text:'Fill: the parent owns the viewport height.'}),
          Signal.scrollRegion({fill:true,content:Signal.list({items})})
        ]
      });
      const reading = Signal.scrollRegion({content:Signal.list({items:[Signal.listItem({
        tile:Signal.listTile({title:'Bounded reading window',detail:'Default content scroll region'})
      })]})});
      return Signal.node('div', {content:[reading,bounded]});
    },
    timeline: function () {
      var turn = function (who, time, text) {
        return Signal.listTile({ title: who, titleNode: Signal.node('span', { content: [Signal.badge({ text: who, variant: 'outline' }), ' ', Signal.node('time', { className: 'caption mono', text: time })] }), supporting: text, stacked: true });
      };
      return Signal.timeline({ label: 'Conversation and feedback', headings: { start: 'Conversation', end: 'Feedback' }, rows: [
        { id: 't1', start: turn('Speaker 1', '0:00:04', 'Let us settle the onboarding plan this month.') },
        { id: 't2', start: turn('Speaker 2', '0:00:19', 'People got the handbook on day one and never opened it again.'),
          end: Signal.card({ surface: 'info', eyebrow: 'Feedback at 0:00:38', supporting: 'What made the handbook easy to ignore?' }) },
        { id: 't3', start: turn('Speaker 1', '0:00:41', 'So we split it into weekly pieces?') },
      ] });
    },
    timelineRow: function () {
      return Signal.node('div', { className: 'timeline', content: Signal.node('div', { className: 'timeline__rows', attributes: { role: 'list', 'aria-label': 'One appended moment' }, content: Signal.timelineRow({ id: 'appended', start: Signal.listTile({ title: 'Speaker 3', supporting: 'Doctors rotate, so a weekly rhythm will not line up.', stacked: true }), end: Signal.card({ surface: 'info', eyebrow: 'Feedback at 0:01:27', supporting: 'Which roles rotate, and how often?' }) }) }) });
    },
    versionTimeline: function () {
      return Signal.versionTimeline({
        open: true,
        nodes: [
          { key: '0', shortTitle: 'v0', shortTime: '09:15', title: 'Version 0', timestamp: 'Dec 10, 09:15', meta: 'Shared with 1 person', status: 'intact', compareRole: 'from', rangeRight: true, badge: { text: 'From', variant: 'info' } },
          { key: '1', shortTitle: 'v1', shortTime: 'Not stored locally', title: 'Version 1', timestamp: 'Dec 10, 10:02', badge: { text: 'Not stored locally', variant: 'caution' }, rangeLeft: true, rangeRight: true, status: 'absent' },
          { key: '2', shortTitle: 'v2', shortTime: '11:30', title: 'Version 2', timestamp: 'Dec 10, 11:30', status: 'intact', rangeLeft: true, rangeRight: true, handoverBoundary: { label: 'Handed over' } },
          { key: 'current', shortTitle: 'Draft', shortTime: 'Unsaved', title: 'Working draft', timestamp: 'Unsaved changes', isDraft: true, badge: { text: 'To', variant: 'info' }, compareRole: 'to', rangeLeft: true, selected: true, status: 'intact' },
        ],
        compareActive: true,
        canStepOlder: true,
        canStepNewer: false,
        bar: {
          readOnly: true,
          readOnlyText: 'Read-only',
          summaryText: 'Comparing Version 0 to Working draft',
          diff: { counterText: '1 of 3 changes', canPrev: false, canNext: true, sideBySideAvailable: false },
          actions: {
            explain: { label: 'Explain changes' },
            proof: { label: 'Inspect proof', active: true },
            download: { label: 'Download' },
            share: { label: 'Share' },
            returnToCurrent: { label: 'Return to current' },
          },
        },
        proof: {
          title: 'Version 0 · Cryptographic proof',
          closeLabel: 'Close proof details',
          facts: [
            { label: 'Signed by', value: 'You' },
            { label: 'Recorded', value: 'Dec 10, 2026 at 09:15' },
            { label: 'Post-quantum proof', value: 'Ed25519 + ML-DSA-65' },
            { label: 'Content fingerprint', value: '9b4f12e08a31c7d50f194b82e1a6c308', code: true },
          ],
        },
      });
    },
    paneSeparator: function () {
      var handle = Signal.paneSeparator({ label: 'Resize library', valueMin: 280, valueMax: 640, valueNow: 360 });
      handle.style.height = '8rem';
      return handle;
    },
    // Issue #469: the themed select is enhanced by the production
    // PapyrusSelect.enhanceSelect from a real native <select>; each specimen
    // is labelled with the application instance it mirrors.
    selectControl: function () {
      function specimen(label, options, enhance) {
        var select = document.createElement('select');
        options.forEach(function (option) {
          var node = document.createElement('option');
          node.value = option.value;
          node.textContent = option.text;
          if (option.flag) node.dataset.flag = option.flag;
          if (option.origin) node.dataset.origin = option.origin;
          if (option.description) node.dataset.description = option.description;
          if (option.selected) node.selected = true;
          if (option.disabled) node.disabled = true;
          select.appendChild(node);
        });
        if (enhance.disabledControl) select.disabled = true;
        var holder = Signal.node('div', { className: 'select-specimen', content: [] });
        holder.appendChild(select);
        PapyrusSelect.enhanceSelect(select, enhance);
        holder.insertBefore(Signal.node('small', { className: 'caption', text: label }), holder.firstChild);
        return holder;
      }
      return Signal.node('div', {
        className: 'select-specimens',
        content: [
          specimen('Model selection (application header, underline trigger)', [
            { value: 'local', text: 'Papyrus (on this computer)', selected: true },
            { value: 'hosted', text: 'Claude' },
            { value: 'openai', text: 'OpenAI' }
          ], { underline: true }),
          specimen('Language selection (application header, right-aligned, flag options)', [
            { value: 'en', text: 'English', flag: 'en', selected: true },
            { value: 'de', text: 'Deutsch', flag: 'de' },
            { value: 'fr', text: 'Français', flag: 'fr' }
          ], { underline: true, align: 'right' }),
          specimen('Model selection with rich options (origin and description, as the application header ships)', [
            { value: 'local', text: 'Papyrus', origin: 'On this computer', description: 'Runs privately on this Mac; documents never leave it.', selected: true },
            { value: 'claude', text: 'Claude', origin: 'Anthropic', description: 'Hosted model; needs an API key and a connection.' },
            { value: 'openai', text: 'OpenAI', origin: 'OpenAI', description: 'Hosted model; needs an API key and a connection.' }
          ], { underline: true }),
          specimen('Default trigger', [
            { value: 'a', text: 'First option', selected: true },
            { value: 'b', text: 'Second option' }
          ], {}),
          specimen('Disabled', [
            { value: 'a', text: 'Unavailable choice', selected: true }
          ], { disabledControl: true })
        ]
      });
    }
  };
  // Role-guidance samples (issue #469): the Buttons & Actions table keeps its
  // documentation copy in the page while every sample renders from the
  // shipped constructors. A page without these hosts skips them.
  var FINGERPRINT = 'bcaac09e6fa44fc3126428d72ca238be511afc6f655407065f60e1380224a411';
  var useSamples = {
    'button-primary': function () { return Signal.button({ text: 'Send', variant: 'primary' }); },
    'button-standard': function () { return Signal.button({ text: 'Rename' }); },
    'button-ghost': function () { return Signal.button({ text: 'Cancel', variant: 'quiet' }); },
    'button-danger-secondary': function () { return Signal.button({ text: 'Disconnect', variant: 'danger-secondary' }); },
    'button-danger-primary': function () { return Signal.button({ text: 'Delete', variant: 'danger-primary' }); },
    'button-disabled': function () { return Signal.button({ text: 'Send', disabled: true }); },
    'icon-buttons': function () {
      return Signal.node('div', { className: 'row', content: [
        Signal.iconButton({ label: 'Documents', symbol: 'description' }),
        Signal.iconButton({ label: 'Comments', symbol: 'comment' })
      ] });
    },
    'floating-action': function () { return Signal.floatingAction({ label: 'New document', symbol: 'add' }); },
    'fingerprint': function () { return Signal.fingerprint({ value: FINGERPRINT }); },
    'fingerprint-full': function () { return Signal.fingerprint({ value: FINGERPRINT, full: true, label: 'Full identity fingerprint' }); },
    'badge-signal': function () { return Signal.badge({ text: 'Signal' }); },
    'badge-info': function () { return Signal.badge({ text: 'Version 3', variant: 'info' }); },
    'badge-live': function () { return Signal.badge({ text: 'Sending', variant: 'live' }); },
    'badge-caution': function () { return Signal.badge({ text: 'Modified', variant: 'caution' }); },
    'badge-success': function () { return Signal.badge({ text: 'Delivered', variant: 'success' }); },
    'badge-error': function () { return Signal.badge({ text: 'Failed', variant: 'error' }); },
    'badge-outline': function () { return Signal.badge({ text: 'Archived', variant: 'outline' }); },
    'badge-action': function () { return Signal.badge({ text: 'Inactive', variant: 'outline', action: { label: 'Use this identity', tooltip: 'Use this identity', symbol: 'chevron_right' } }); },
    'badge-two-actions': function () { return Signal.badge({ text: 'Project', variant: 'outline', leading: { symbol: 'folder', action: { label: 'Open project location', tooltip: 'Reveal project location' } }, action: { label: 'Remove project', tooltip: 'Detach project', symbol: 'close', danger: true } }); },
    'badge-informational': function () { return Signal.badge({ text: 'Version 3', variant: 'info' }); },
    'facts-grid': function () {
      return Signal.card({
        title: 'Plugin summary',
        badges: Signal.badge({ text: 'Connected', variant: 'success' }),
        content: Signal.factsGrid({
          facts: [
            { label: 'Owner', value: 'GitHub tools' },
            { label: 'Components', value: '1 Skill · 1 server' },
            { label: 'Tools', value: 'Live discovery' },
            { label: 'Version', value: '2.0.0' }
          ]
        })
      });
    },
    'compact-facts': function () {
      return Signal.card({
        title: 'Plugin summary',
        badges: Signal.badge({ text: 'Connected', variant: 'success' }),
        content: Signal.factsGrid({
          density: 'compact',
          facts: [
            { label: 'Owner', value: 'GitHub tools' },
            { label: 'Components', value: '1 Skill · 1 server' },
            { label: 'Tools', value: 'Live discovery' },
            { label: 'Version', value: '2.0.0' }
          ]
        })
      });
    }
  };
  document.querySelectorAll('[data-use-sample]').forEach(function (host) {
    var build = useSamples[host.dataset.useSample];
    if (build) host.replaceChildren(build());
  });

  document.querySelectorAll('[data-signal-component]').forEach(function (host) {
    var owner = host.dataset.signalComponent;
    var header = Signal.node('header', {
      className: 'constructor-specimen__header',
      content: [
        Signal.node('h3', { className: 'constructor-specimen__name', text: host.dataset.signalName }),
        Signal.node('code', { className: 'constructor-specimen__owner', text: host.dataset.signalOwner || ('PapyrusSignal.' + owner) })
      ]
    });
    host.replaceChildren(header, examples[owner]());
    if (owner === 'spotlight' && Signal.spotlight.layout) {
      var live = host.querySelector('.spotlight');
      if (live) {
        var placeLive = function () { Signal.spotlight.layout(live); };
        placeLive();
        window.addEventListener('resize', placeLive);
        if (typeof IntersectionObserver === 'function') {
          var io = new IntersectionObserver(function (entries) {
            if (entries.some(function (entry) { return entry.isIntersecting; })) placeLive();
          });
          io.observe(host);
        }
      }
    }
  });
  var cardVariations = [
    ['Panel', 'panel', 'The default neutral panel surface.'],
    ['Raised', 'raised', 'A raised neutral surface for visual emphasis.'],
    ['Information', 'info', 'A soft information surface.'],
    ['Live', 'live', 'A soft surface for active work.'],
    ['Caution', 'caution', 'A soft caution surface.'],
    ['Success', 'success', 'A soft success surface.'],
    ['Error', 'error', 'A soft failure surface with an error edge.'],
    ['Frameless', 'frameless', 'Semantic components such as Snackbar and Tab own the outer presentation.']
  ];
  var variationHost = document.getElementById('canonical-card-variations');
  if (variationHost) cardVariations.forEach(function (entry) {
    var framed = entry[1] !== 'frameless';
    var surface = entry[1];
    var specimen = Signal.node('section', {
      className: ['card', 'constructor-variation'],
      attributes: { 'data-card-variation-host': entry[1] },
      content: [
        Signal.node('header', {
          className: 'constructor-specimen__header',
          content: [
            Signal.node('h3', { className: 'constructor-specimen__name', text: 'Card · ' + entry[0] }),
            Signal.node('code', { className: 'constructor-specimen__owner', text: 'PapyrusSignal.card' })
          ]
        }),
        Signal.card({
          title: entry[0],
          supporting: entry[2],
          surface: framed ? surface : undefined,
          framed: framed,
          attributes: framed
            ? { 'data-card-surface': surface, role: surface === 'info' ? 'note' : null }
            : { 'data-card-frameless': 'true' }
        })
      ]
    });
    variationHost.append(specimen);
  });
  if (variationHost) {
    var rail = Signal.actionGroup({
      actions: [
        Signal.iconButton({ variant: 'quiet', symbol: 'comment', label: 'Comment on Editorial' }),
        Signal.iconButton({ variant: 'quiet', symbol: 'undo', label: 'Reset Editorial to version 1' })
      ]
    });
    variationHost.append(Signal.node('section', {
      className: ['card', 'constructor-variation'],
      attributes: { 'data-card-variation-host': 'context-actions' },
      content: [
        Signal.node('header', {
          className: 'constructor-specimen__header',
          content: [
            Signal.node('h3', { className: 'constructor-specimen__name', text: 'Card · Contextual actions' }),
            Signal.node('code', { className: 'constructor-specimen__owner', text: 'PapyrusSignal.card' })
          ]
        }),
        Signal.card({
          title: 'Editorial',
          supporting: 'Version 1',
          content: Signal.node('p', { className: 'caption', text: 'Hover or focus the card to reveal quiet actions.' }),
          contextActions: rail,
          attributes: { 'data-card-context-actions': 'true' }
        })
      ]
    }));
  }
})();
