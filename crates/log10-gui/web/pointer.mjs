// Pointer drags on `data-drag` handles (design R2 M1): the page only reports positions in CSS px
// relative to the `.desktop` element; thresholds, drop zones and rendering belong to Rust.
export function handleOf(root,target){
  const el=target?.closest?.('[data-drag]');
  if(!el||!root.contains(el))return null;
  const button=target.closest('button');
  const handle=el.getAttribute('data-drag');
  return (button&&button!==el)||!handle?null:{el,handle};
}
export function installPointer(root,doc,{push,desktop,raf,caf,graph=null}){
  let drag=null,frame=0,pending=null;
  // A graph bubble reports its position inside the (zoomed) graph in unzoomed px (D-GDRAG31);
  // everything else is relative to `.desktop`.
  const point=(event,hit)=>{
    if(hit?.handle?.startsWith('node:'))return graph?.(hit.el,event)||null;
    const box=desktop()?.getBoundingClientRect();return box?{x:event.clientX-box.left,y:event.clientY-box.top}:null;};
  const report=(phase,at,over)=>push('pointer',null,over?{phase,handle:drag.handle,...at,over}:{phase,handle:drag.handle,...at});
  // A grabbed window follows the pointer every frame, like a native title bar (R8). Only the
  // individual `translate`/`z-index` style properties of the existing window change (CSSOM, allowed
  // by the style-src CSP; Dioxus owns left/top/size and the nodes). Rust still decides the drop.
  const follow=at=>{
    const win=drag?.win;if(!win||!at)return;
    const dx=at.x-drag.start.x,dy=at.y-drag.start.y;
    if(!drag.moving&&Math.hypot(dx,dy)<5)return;
    drag.moving=true;win.style.translate=drag.axis==='x'?`${dx}px 0px`:`${dx}px ${dy}px`;win.style.zIndex='40';
  };
  const clear=win=>{win.style.translate='';win.style.zIndex='';};
  // After a drop the window stays under the pointer until Rust renders its new place (its left/top
  // change), so it never flashes back to where it started; a refused drop returns it after 250 ms.
  const settle=(win,dropped)=>{
    if(!win)return;
    const Observer=globalThis.MutationObserver;
    if(!dropped||!Observer){clear(win);return;}
    const was=[win.style.left,win.style.top,win.style.width,win.style.height].join();
    let timer=0;const observer=new Observer(()=>{if([win.style.left,win.style.top,win.style.width,win.style.height].join()!==was)done();});
    const done=()=>{observer.disconnect();clearTimeout(timer);clear(win);};
    observer.observe(win,{attributes:true,attributeFilter:['style']});timer=setTimeout(done,250);
  };
  const flush=()=>{frame=0;if(pending&&drag){follow(pending);report('move',pending);}pending=null;};
  const finish=(phase,at,event)=>{
    if(frame){caf(frame);frame=0;}
    if(pending){report('move',pending);pending=null;}
    // A session tab reports the tab it was dropped on (the page knows the tab boxes; Rust the order).
    // The dragged tab itself follows the pointer, so the first tab under it other than itself wins.
    const over=phase==='up'&&drag.axis==='x'&&event?(doc.elementsFromPoint?.(event.clientX,event.clientY)||[]).map(e=>e.closest?.('[data-drag^="stab:"]')).find(e=>e&&e!==drag.el)?.getAttribute('data-drag'):null;
    report(phase,at,over||null);
    const done=drag;drag=null;settle(done.win,phase==='up'&&done.moving&&done.axis!=='x');
    // A dragged tab or bubble is not also clicked (the click would switch conversations).
    if(done.moving&&(done.axis==='x'||done.handle.startsWith('node:'))){const view=doc.defaultView;const swallow=e=>{e.stopImmediatePropagation();e.preventDefault();};view?.addEventListener?.('click',swallow,{capture:true,once:true});view?.setTimeout?.(()=>view.removeEventListener('click',swallow,{capture:true}),300);}
    try{done.el.releasePointerCapture?.(done.id);}catch{}
  };
  root.addEventListener('pointerdown',event=>{
    if(drag||event.button!==0||event.isPrimary===false)return;
    const hit=handleOf(root,event.target),at=hit&&point(event,hit);
    if(!at||!push('pointer',null,{phase:'down',handle:hit.handle,...at}))return;
    hit.el.setPointerCapture?.(event.pointerId);
    const tab=hit.handle.startsWith('stab:');
    const win=hit.handle.startsWith('pane:')?hit.el.closest?.('.window')||null:tab?hit.el:null;
    drag={...hit,id:event.pointerId,last:at,start:at,win,moving:false,axis:tab?'x':'xy'};event.preventDefault();
  });
  root.addEventListener('pointermove',event=>{
    const at=drag&&event.pointerId===drag.id?point(event,drag):null;
    if(!at)return;
    if(!drag.win&&!drag.moving&&Math.hypot(at.x-drag.start.x,at.y-drag.start.y)>=5)drag.moving=true;
    drag.last=at;pending=at;if(!frame)frame=raf(flush);
  });
  root.addEventListener('pointerup',event=>{if(drag&&event.pointerId===drag.id)finish('up',point(event,drag)||drag.last,event);});
  root.addEventListener('pointercancel',event=>{if(drag&&event.pointerId===drag.id)finish('cancel',drag.last);});
  root.addEventListener('lostpointercapture',event=>{if(drag&&event.pointerId===drag.id)finish('cancel',drag.last);});
  doc.addEventListener('keydown',event=>{
    if(event.key!=='Escape'||!drag)return;
    event.preventDefault();event.stopImmediatePropagation();finish('cancel',drag.last);
  },true);
}
