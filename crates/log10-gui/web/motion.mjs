// Geometry only; Dioxus exclusively owns the nodes inside root. The graph carries a revision
// (`data-rev`, a hash of its ids and centres): when unchanged and no glide is still running,
// neither the snapshot nor the glide touches layout.
const NONE=new Map();
const measured=new WeakMap();
// Any zoom, pan, fit or resize moves the bubbles on screen without changing the revision.
let epoch=0;
export function before(root){
  const world=root.querySelector('.graph-world');
  if(!world)return NONE;
  const rev=world.dataset?.rev,hit=measured.get(root),moving=gliding(world).length>0;
  if(rev!==undefined&&hit?.rev===rev&&hit.epoch===epoch&&!moving)return hit.map;
  const map=new Map([...root.querySelectorAll('.graph-world .bubble[data-node]')].map(el=>{
    const r=el.getBoundingClientRect();
    return [el.dataset.node,{x:r.x,y:r.y,w:r.width,h:r.height,parent:el.dataset.parent}];
  }));
  map.camera=camera(world);
  map.rev=rev;map.epoch=epoch;
  if(moving)measured.delete(root);else measured.set(root,{rev,epoch,map});
  return map;
}
const DRAG_GLIDE=180;
const gliding=world=>(world?.getAnimations?.({subtree:true})||[]).filter(a=>a.id==='log10-glide');
function stopGlides(root){
  const active=gliding(root.querySelector('.graph-world'));if(!active.length)return;
  for(const animation of active)animation.cancel();
  measured.delete(root);
}
export function after(root,previous,reduced){
  const world=root.querySelector('.graph-world');
  // The bubble held by the pointer follows it each frame (gliding would lag behind); the ones pushed
  // aside glide from where they are drawn now (measured mid-flight), so a push is never a snap.
  if(reduced){stopGlides(root);return;}
  const held=world?.dataset?.dragging!==undefined?world.dataset.held??'':null;
  if(!world?!previous.size:previous.rev!==undefined&&world.dataset?.rev===previous.rev&&previous.epoch===epoch)return;
  // `previous` measured the visible position. Remove old transforms before measuring the new
  // destination, and keep at most one live glide per bubble during repeated drag updates.
  stopGlides(root);
  const current=before(root),ease='cubic-bezier(.16,1,.3,1)',z=zoomOf(world);
  for(const el of root.querySelectorAll('.graph-world .bubble[data-node]')){
    if(held!==null&&el.dataset.node===held)continue;
    const now=current.get(el.dataset.node),old=previous.get(el.dataset.node);
    const parent=previous.get(el.dataset.parent)||current.get(el.dataset.parent)||now;
    // Rectangles are screen pixels; WAAPI translates inside the zoomed world in local pixels.
    const dx=(old?old.x-now.x:parent.x+parent.w/2-now.x-now.w/2)/z;
    const dy=(old?old.y-now.y:parent.y+parent.h/2-now.y-now.h/2)/z;
    if(!old||Math.hypot(dx,dy)*z>.5)el.animate(old?[{translate:`${dx}px ${dy}px`},{translate:'0 0'}]:[{translate:`${dx}px ${dy}px`,scale:.4,opacity:0},{translate:'0 0',scale:1,opacity:1}],{id:'log10-glide',duration:old?(held===null?350:DRAG_GLIDE):320,easing:ease});
  }
  const layer=root.ownerDocument.getElementById('motion-layer');
  if(!layer)return;
  for(const [id,old] of previous){if(current.has(id))continue;
    const ghost=root.ownerDocument.createElement('div');ghost.className='bubble-ghost';
    Object.assign(ghost.style,{left:`${old.x}px`,top:`${old.y}px`,width:`${old.w}px`,height:`${old.h}px`});
    layer.append(ghost);const animation=ghost.animate([{opacity:1,scale:1},{opacity:0,scale:.6}],{duration:220,easing:ease});
    animation.finished.then(()=>ghost.remove(),()=>ghost.remove());
  }
}
// A streaming reply keeps the conversation's bottom in view only while the person is already at
// it; anyone who scrolled up is left where they are. Measured before the patch, applied after.
const NEAR_BOTTOM=24;
// The log also opens at its latest row (first render, another conversation's tab) and jumps there
// when the person sends a message, unless they scrolled up meanwhile.
const lastUser=log=>{const rows=log?.querySelectorAll?.('.log-row[data-kind="User"]');return rows?.length?rows[rows.length-1]:null;};
export function pin(root){
  const log=root.querySelector('.history');
  return {log,session:log?.dataset?.session,sent:lastUser(log),bottom:!!log&&log.scrollHeight-log.scrollTop-log.clientHeight<=NEAR_BOTTOM};
}
export function follow(root,pinned){
  const log=root.querySelector('.history');
  if(!log||log.hidden)return;
  const fresh=pinned.log!==log||pinned.session!==log.dataset?.session;
  const sent=!fresh&&lastUser(log)!==pinned.sent;
  if(fresh||sent||pinned.bottom)log.scrollTop=log.scrollHeight;
}
// The whole graph is always visible: unless the person has zoomed or panned it, it is scaled
// (never above 1) to fit the stage and centred. Wheel zoom or a pan marks it touched; a double
// click on the background or the fit button clears that and fits again. A resize refits an
// untouched graph.
// D-GDRAG31: the wheel zooms the graph around the pointer (also Ctrl+wheel and touchpad pinch,
// whose WebView page zoom is cancelled here) within ZOOM, and dragging the empty background pans it.
// The zoom is the world's CSS `zoom` (CSSOM, like a dragged window's translate), so the scroller,
// bubble hit tests and Rust's layout keep one unzoomed coordinate frame.
export const ZOOM={min:.25,max:2.5};
export function zoomed(z,deltaY,mode=0){
  const next=z*Math.exp(Math.max(-8,Math.min(8,-deltaY*(mode===1?16:mode===2?400:1)*.002)));
  return Number.isFinite(next)?Math.min(ZOOM.max,Math.max(ZOOM.min,next)):z;
}
export const zoomOf=world=>Number(world?.style?.zoom)||1;
// A pointer inside the drawn graph, in unzoomed px from its corner (the frame Rust's bubble drag uses).
export function graphPoint(el,event){
  const world=el?.closest?.('.graph-world'),box=world?.getBoundingClientRect?.();
  if(!box)return null;const z=zoomOf(world);
  return {x:(event.clientX-box.left)/z,y:(event.clientY-box.top)/z};
}
// The graph point under the pointer stays under it: measure, zoom, then scroll by the difference.
export function zoomAt(scroll,world,event){
  const z=zoomOf(world),next=zoomed(z,event.deltaY,event.deltaMode);
  if(next===z)return false;
  const box=world.getBoundingClientRect(),u=(event.clientX-box.left)/z,v=(event.clientY-box.top)/z;
  world.style.zoom=String(next);epoch++;
  const moved=world.getBoundingClientRect();
  scroll.scrollLeft+=moved.left+u*next-event.clientX;scroll.scrollTop+=moved.top+v*next-event.clientY;
  return true;
}
const watched=new WeakSet(),view=new WeakMap(),rooted=new WeakSet(),resizes=new WeakMap(),PAD=16;
const stateOf=scroll=>{let s=view.get(scroll);if(!s){s={touched:false,dirty:true,rev:null,world:null};view.set(scroll,s);}return s;};
// Rust's tight frame can grow in either direction while dragging. Preserve the graph origin
// inside its viewport, including when flex centring changes or the scroll range shrinks.
function camera(world){
  const scroll=world?.closest?.('.graph-scroll');
  if(!scroll||world.dataset.originX===undefined||world.dataset.originY===undefined)return null;
  const box=world.getBoundingClientRect(),viewport=scroll.getBoundingClientRect(),z=zoomOf(world);
  return {world,x:box.left-viewport.left-Number(world.dataset.originX)*z,y:box.top-viewport.top-Number(world.dataset.originY)*z};
}
function anchor(world,previous){
  if(previous?.world!==world)return;
  const now=camera(world);if(!now)return;
  const dx=previous.x-now.x,dy=previous.y-now.y;if(Math.hypot(dx,dy)<.01)return;
  const [x=0,y=0]=(world.style.translate||'').split(' ').map(v=>parseFloat(v)||0),z=zoomOf(world);
  world.style.translate=`${x+dx/z}px ${y+dy/z}px`;epoch++;
}
export function fitScale(sw,sh,w,h){
  if(!(w>0&&h>0&&sw>0&&sh>0))return 1;
  return Math.min(1,Math.max(.25,Math.min((sw-PAD)/w,(sh-PAD)/h)));
}
// The world's size is its own inline width/height (unzoomed px), so no layout read is needed for it.
function place(scroll,world){
  const w=parseFloat(world.style?.width)||world.offsetWidth,h=parseFloat(world.style?.height)||world.offsetHeight;
  const sw=scroll.clientWidth,sh=scroll.clientHeight;
  if(!(w>0&&h>0&&sw>0&&sh>0))return;
  const z=fitScale(sw,sh,w,h);
  world.style.translate='';world.style.zoom=String(z);epoch++;
  scroll.scrollLeft=Math.max(0,(w*z-sw)/2);scroll.scrollTop=Math.max(0,(h*z-sh)/2);
}
function refit(scroll){
  const world=scroll.querySelector('.graph-world');if(!world)return;
  const s=stateOf(scroll);
  s.touched=false;s.dirty=false;s.rev=world.dataset?.rev??'';s.world=world;place(scroll,world);
}
function watch(scroll){
  watched.add(scroll);const s=stateOf(scroll),mark=()=>{s.touched=true;};let pan=null;
  scroll.addEventListener('scroll',()=>{epoch++;},{passive:true});
  for(const type of ['keydown','touchstart'])scroll.addEventListener(type,mark,{passive:true});
  scroll.addEventListener('wheel',e=>{
    const world=scroll.querySelector('.graph-world');if(!world)return;
    e.preventDefault();mark();zoomAt(scroll,world,e);
  },{passive:false});
  const background=t=>t===scroll||t?.classList?.contains?.('graph-world');
  scroll.addEventListener('pointerdown',e=>{
    if(e.button!==0||!background(e.target))return;
    pan={id:e.pointerId,x:e.clientX,y:e.clientY,left:scroll.scrollLeft,top:scroll.scrollTop};
    try{scroll.setPointerCapture?.(e.pointerId);}catch{}
  });
  scroll.addEventListener('pointermove',e=>{
    if(!pan||e.pointerId!==pan.id)return;
    mark();epoch++;scroll.scrollLeft=pan.left-(e.clientX-pan.x);scroll.scrollTop=pan.top-(e.clientY-pan.y);
  });
  for(const type of ['pointerup','pointercancel','lostpointercapture'])scroll.addEventListener(type,e=>{if(pan&&e.pointerId===pan.id)pan=null;});
  scroll.addEventListener('dblclick',e=>{if(background(e.target))refit(scroll);});
}
export function close(root){resizes.get(root)?.observer.disconnect();resizes.delete(root);stopGlides(root);measured.delete(root);}
export function fit(root,previous){
  if(!rooted.has(root)&&root.addEventListener){
    rooted.add(root);
    // Physical clicks only, like every other input the page forwards.
    root.addEventListener('click',e=>{if(e.isTrusted&&e.target?.closest?.('[data-fit]'))for(const scroll of root.querySelectorAll('.graph-scroll'))refit(scroll);});
  }
  const scrolls=new Set(root.querySelectorAll('.graph-scroll'));
  if(!scrolls.size){close(root);return;}
  if(typeof ResizeObserver==='function'){
    let sizes=resizes.get(root);
    if(!sizes){
      const observer=new ResizeObserver(entries=>{for(const {target} of entries){epoch++;const s=stateOf(target);if(s.touched)s.dirty=true;else refit(target);}});
      sizes={observer,scrolls:new Set()};resizes.set(root,sizes);
    }
    for(const scroll of sizes.scrolls)if(!scrolls.has(scroll))sizes.observer.unobserve(scroll);
    for(const scroll of scrolls)if(!sizes.scrolls.has(scroll))sizes.observer.observe(scroll);
    sizes.scrolls=scrolls;
  }
  for(const scroll of scrolls){
    if(!watched.has(scroll))watch(scroll);
    const world=scroll.querySelector('.graph-world');if(!world)continue;
    const s=stateOf(scroll),rev=world.dataset?.rev??'';
    if(world.dataset?.dragging!==undefined)s.touched=true;
    if(s.touched){if(previous?.rev!==rev)anchor(world,previous?.camera);continue;}
    if(!s.dirty&&s.world===world&&s.rev===rev)continue;
    s.dirty=false;s.rev=rev;s.world=world;place(scroll,world);
  }
}
