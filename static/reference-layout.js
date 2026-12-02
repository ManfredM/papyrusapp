// GENERATED from design-system/reference-layout.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
// REQ-PAP-338 / DET-PAP-333: pure, reusable reference graph projections and bounded layout.
(function(root){'use strict';
  const overlaps=(a,b)=>a.x<b.x+b.width+16&&a.x+a.width+16>b.x&&a.y<b.y+b.height+16&&a.y+a.height+16>b.y;
  const center=n=>({x:n.x+n.width/2,y:n.y+n.height/2});
  const turn=(a,b,c)=>(b.x-a.x)*(c.y-a.y)-(b.y-a.y)*(c.x-a.x);
  const crosses=(a,b,c,d)=>turn(a,b,c)*turn(a,b,d)<0&&turn(c,d,a)*turn(c,d,b)<0;
  function layoutScore(items,connections) {
    let score=0;
    for(let i=0;i<items.length;i++)for(let j=i+1;j<items.length;j++)if(overlaps(items[i],items[j]))score+=1e9;
    const lines=connections.map(e=>({e,a:items.find(n=>n.id===e.source),b:items.find(n=>n.id===e.target)})).filter(l=>l.a&&l.b);
    for(let i=0;i<lines.length;i++){
      const l=lines[i],a=center(l.a),b=center(l.b);score+=Math.hypot(a.x-b.x,a.y-b.y);
      for(const n of items){
        if(n.id===l.e.source||n.id===l.e.target)continue;
        const corners=[{x:n.x-8,y:n.y-8},{x:n.x+n.width+8,y:n.y-8},{x:n.x+n.width+8,y:n.y+n.height+8},{x:n.x-8,y:n.y+n.height+8}];
        if(corners.some((c,k)=>crosses(a,b,c,corners[(k+1)%4])))score+=1e6;
      }
      for(let j=i+1;j<lines.length;j++){
        const r=lines[j];
        if([l.e.source,l.e.target].some(id=>id===r.e.source||id===r.e.target))continue;
        if(crosses(a,b,center(r.a),center(r.b)))score+=1e4;
      }
    }
    return score;
  }
  function optimizeLayout(items,connections) {
    let positioned=items.map(n=>({...n}));const before=layoutScore(positioned,connections);
    if(positioned.some((n,i)=>positioned.slice(i+1).some(other=>overlaps(n,other)))){
      const width=Math.max(0,...positioned.map(n=>n.width))+80,height=Math.max(0,...positioned.map(n=>n.height))+80;
      positioned.forEach((n,i)=>{n.x=40+(i%3)*width;n.y=40+Math.floor(i/3)*height;});
    }
    let score=layoutScore(positioned,connections);
    for(let pass=0;pass<24;pass++){
      let improved=false;
      for(let i=0;i<positioned.length;i++)for(let j=i+1;j<positioned.length;j++){
        const a=positioned[i],b=positioned[j];
        const trial=positioned.map(n=>({...n}));trial[i].x=b.x;trial[i].y=b.y;trial[j].x=a.x;trial[j].y=a.y;
        const next=layoutScore(trial,connections);
        if(next<score){positioned=trial;score=next;improved=true;}
      }
      // REQ-PAP-338 / DET-PAP-333: free positions escape the fixed-column swap minimum.
      for(const step of [160,80,40])for(let i=0;i<positioned.length;i++){
        const a=positioned[i];
        const neighbors=connections.filter(e=>e.source===a.id||e.target===a.id).map(e=>positioned.find(n=>n.id===(e.source===a.id?e.target:e.source))).filter(n=>n&&n.id!==a.id);
        const candidates=[[-step,0],[step,0],[0,-step],[0,step],[-step,-step],[step,-step],[-step,step],[step,step]].map(([x,y])=>({x:Math.max(40,a.x+x),y:Math.max(40,a.y+y)}));
        if(neighbors.length)candidates.push({x:a.x,y:Math.max(40,neighbors.reduce((sum,n)=>sum+n.y+n.height/2,0)/neighbors.length-a.height/2)});
        for(const point of candidates){
          const trial=positioned.map(n=>({...n}));Object.assign(trial[i],point);
          const next=layoutScore(trial,connections);
          if(next<score){positioned=trial;score=next;improved=true;}
        }
      }
      if(!improved)break;
    }
    return {nodes:positioned,before,after:score};
  }
  function workspaceGraph(items,connections,roots) {
    const ids=new Set(items.filter(n=>n.kind==='document'&&roots.includes(n.id)).map(n=>n.id));
    let changed=true;
    while(changed){changed=false;for(const e of connections)if(ids.has(e.source)&&!ids.has(e.target)&&items.some(n=>n.id===e.target)){ids.add(e.target);changed=true;}}
    return {nodes:items.filter(n=>ids.has(n.id)),edges:connections.filter(e=>ids.has(e.source)&&ids.has(e.target))};
  }
  function expandIncoming(displayed,items,connections,target) {
    const ids=new Set(displayed.nodes.map(n=>n.id));
    if(!displayed.nodes.some(n=>n.id===target&&n.kind==='document'))return {nodes:[...displayed.nodes],edges:[...displayed.edges]};
    for(const e of connections)if(e.target===target&&items.some(n=>n.id===e.source&&n.kind==='document'))ids.add(e.source);
    return {nodes:items.filter(n=>ids.has(n.id)),edges:connections.filter(e=>ids.has(e.source)&&ids.has(e.target))};
  }

  function validate(items,connections){
    if(!Array.isArray(items)||!Array.isArray(connections))throw new TypeError('nodes and edges must be arrays');
    const ids=new Set();for(const n of items){if(!n||typeof n.id!=='string'||!n.id||ids.has(n.id))throw new TypeError('unique node ids required');ids.add(n.id);}
    for(const e of connections)if(!e||!ids.has(e.source)||!ids.has(e.target))throw new TypeError('edge endpoints must exist');
  }
  function components(items,connections){
    validate(items,connections);const adj=new Map(items.map(n=>[n.id,[]])),rev=new Map(items.map(n=>[n.id,[]]));
    for(const e of connections){adj.get(e.source).push(e.target);rev.get(e.target).push(e.source);}
    const seen=new Set(),order=[];
    for(const {id} of items){if(seen.has(id))continue;seen.add(id);const stack=[[id,0]];
      while(stack.length){const top=stack.at(-1),children=adj.get(top[0]);if(top[1]<children.length){const child=children[top[1]++];if(!seen.has(child)){seen.add(child);stack.push([child,0]);}}else{order.push(top[0]);stack.pop();}}
    }
    seen.clear();const result=[];for(const id of order.reverse()){if(seen.has(id))continue;const group=[],stack=[id];seen.add(id);while(stack.length){const next=stack.pop();group.push(next);for(const child of rev.get(next))if(!seen.has(child)){seen.add(child);stack.push(child);}}result.push(group.sort());}return result;
  }
  function seedLayout(items,connections){
    const groups=components(items,connections),index=new Map();groups.forEach((g,i)=>g.forEach(id=>index.set(id,i)));
    const dag=groups.map(()=>new Set()),degree=groups.map(()=>0),rank=groups.map(()=>0);
    for(const e of connections){const a=index.get(e.source),b=index.get(e.target);if(a!==b&&!dag[a].has(b)){dag[a].add(b);degree[b]++;}}
    const queue=groups.map((_,i)=>i).filter(i=>degree[i]===0);for(let i=0;i<queue.length;i++){const a=queue[i];for(const b of dag[a]){rank[b]=Math.max(rank[b],rank[a]+1);if(--degree[b]===0)queue.push(b);}}
    const sizes=groups.map(g=>{const ns=g.map(id=>items.find(n=>n.id===id)),w=Math.max(196,...ns.map(n=>n.width||196)),h=Math.max(280,...ns.map(n=>n.height||280)),r=g.length>1?Math.max(w,h)*(g.length+1)/(2*Math.PI)+Math.max(w,h)/2:0;return {w,h,r,width:2*r+w,height:2*r+h};});
    const widths=[];sizes.forEach((s,i)=>widths[rank[i]]=Math.max(widths[rank[i]]||0,s.width));const offsets=[40];for(let i=1;i<widths.length;i++)offsets[i]=offsets[i-1]+widths[i-1]+80;
    const bottoms=[],positioned=[];groups.forEach((g,i)=>{const size=sizes[i],x=offsets[rank[i]],y=bottoms[rank[i]]||40;bottoms[rank[i]]=y+size.height+80;
      g.forEach((id,j)=>{const n=items.find(n=>n.id===id),angle=2*Math.PI*j/g.length;positioned.push({...n,width:n.width||196,height:n.height||280,x:x+size.r+(size.r?Math.cos(angle)*size.r:0),y:y+size.r+(size.r?Math.sin(angle)*size.r:0)});});
    });return items.map(n=>positioned.find(p=>p.id===n.id));
  }
  function arrange(items,connections){validate(items,connections);const supplied=items.every(n=>[n.x,n.y,n.width,n.height].every(Number.isFinite));return optimizeLayout(supplied?items:seedLayout(items,connections),connections);}
  function referenceStatus(edge,items=[]){
    if(![edge.source,edge.target].every(id=>items.find(n=>n.id===id)?.kind==='document'))return 'not-applicable';
    if(['current','outdated','unknown'].includes(edge.freshness))return edge.freshness;
    const accessed=edge.accessed_hash||edge.accessedVersion,current=items.find(n=>n.id===edge.target)?.content_hash||edge.currentVersion;
    // REQ-PAP-338 / DET-PAP-333: draft edits are not older document versions.
    const initial=items.find(n=>n.id===edge.target)?.version_state?.kind==='initial';
    return !accessed||!current?'unknown':initial||accessed===current?'current':'outdated';
  }
const api={validate,components,seedLayout,arrange,optimizeLayout,layoutScore,workspaceGraph,expandIncoming,referenceStatus,center};
if(typeof module!=='undefined')module.exports=api;root.PapyrusReferenceLayout=Object.freeze(api);
})(typeof window==='undefined'?globalThis:window);
