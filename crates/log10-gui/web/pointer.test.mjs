import assert from 'node:assert/strict';
import {test} from 'node:test';
import {handleOf,installPointer} from './pointer.mjs';
function target(handle,extra={}){
  const el={handle,captured:[],released:[],getAttribute:name=>name==='data-drag'?el.handle:null,closest(selector){return selector==='[data-drag]'?this:selector==='button'?(this.tagName==='BUTTON'?this:null):null;},
    setPointerCapture(id){this.captured.push(id);},releasePointerCapture(id){this.released.push(id);},...extra};
  return el;
}
function fixture(){
  const handlers={},docHandlers={},pushed=[],frames=new Map();let next=1;
  const attached=new Set(),root={contains:el=>attached.has(el),addEventListener:(type,handler)=>{handlers[type]=handler;}};
  const doc={addEventListener:(type,handler)=>{docHandlers[type]=handler;}};
  const box={left:100,top:50};
  installPointer(root,doc,{push:(t,node,payload)=>{pushed.push({t,node,...payload});return true;},desktop:()=>({getBoundingClientRect:()=>box}),
    raf:callback=>{frames.set(next,callback);return next++;},caf:id=>frames.delete(id)});
  const handle=target('split:ab');attached.add(handle);
  const event=(extra)=>({button:0,isPrimary:true,pointerId:1,target:handle,clientX:0,clientY:0,prevented:false,preventDefault(){this.prevented=true;},...extra});
  const tick=()=>{const run=[...frames.values()];frames.clear();for(const callback of run)callback();};
  return {handlers,docHandlers,pushed,frames,attached,handle,event,tick,box};
}
test('pointerdown on a data-drag handle captures and reports coordinates relative to .desktop',()=>{
  const {handlers,pushed,handle,event}=fixture();
  const down=event({clientX:130,clientY:90});handlers.pointerdown(down);
  assert.deepEqual(pushed,[{t:'pointer',node:null,phase:'down',handle:'split:ab',x:30,y:40}]);
  assert.deepEqual(handle.captured,[1]);assert.equal(down.prevented,true);
});
test('moves are coalesced per animation frame (latest wins); down and up are never dropped',()=>{
  const {handlers,pushed,frames,event,tick}=fixture();
  handlers.pointerdown(event({clientX:110,clientY:60}));
  for(const x of [120,130,140])handlers.pointermove(event({clientX:x,clientY:70}));
  assert.equal(frames.size,1);assert.equal(pushed.length,1);
  tick();assert.deepEqual(pushed.at(-1),{t:'pointer',node:null,phase:'move',handle:'split:ab',x:40,y:20});
  handlers.pointermove(event({clientX:150,clientY:80}));handlers.pointermove(event({clientX:160,clientY:90}));
  handlers.pointerup(event({clientX:170,clientY:95}));
  assert.equal(frames.size,0,'the frame is cancelled');
  assert.deepEqual(pushed.slice(2).map(p=>[p.phase,p.x,p.y]),[['move',60,40],['up',70,45]],'the last move precedes up');
  handlers.pointermove(event({clientX:1,clientY:1}));handlers.pointerup(event());assert.equal(pushed.length,4,'idle after the drag');
});
test('Escape while dragging sends a cancel once, releases capture and swallows the key',()=>{
  const {handlers,docHandlers,pushed,handle,event}=fixture();
  const other={key:'Escape',preventDefault(){this.prevented=true;},stopImmediatePropagation(){this.stopped=true;}};
  docHandlers.keydown(other);assert.equal(pushed.length,0);assert.equal(other.prevented,undefined,'no drag: Escape belongs to Rust');
  handlers.pointerdown(event({clientX:110,clientY:60}));handlers.pointermove(event({clientX:120,clientY:70}));
  const escape={key:'Escape',preventDefault(){this.prevented=true;},stopImmediatePropagation(){this.stopped=true;}};
  docHandlers.keydown(escape);
  assert.ok(escape.prevented&&escape.stopped);assert.deepEqual(handle.released,[1]);
  assert.deepEqual(pushed.slice(1).map(p=>[p.phase,p.x,p.y]),[['move',20,20],['cancel',20,20]]);
  handlers.pointerup(event());docHandlers.keydown({key:'Escape',preventDefault(){},stopImmediatePropagation(){}});assert.equal(pushed.length,3);
});
test('pointercancel and a lost capture cancel the drag; other pointers and buttons are ignored',()=>{
  const {handlers,pushed,event}=fixture();
  handlers.pointerdown(event({button:2}));handlers.pointerdown(event({isPrimary:false}));assert.equal(pushed.length,0);
  handlers.pointerdown(event({clientX:100,clientY:50}));handlers.pointerdown(event({pointerId:2}));
  handlers.pointermove(event({pointerId:2,clientX:5,clientY:5}));handlers.pointerup(event({pointerId:2}));assert.equal(pushed.length,1,'foreign pointers do nothing');
  handlers.pointercancel(event());assert.deepEqual(pushed.map(p=>p.phase),['down','cancel']);
  handlers.pointerdown(event());handlers.lostpointercapture(event());assert.deepEqual(pushed.map(p=>p.phase),['down','cancel','down','cancel']);
});
test('a button inside the header starts no drag unless it is the handle; the handle must be inside the root',()=>{
  const {handlers,pushed,attached,event}=fixture();
  const header=target('pane:3');attached.add(header);
  const button={tagName:'BUTTON',closest(selector){return selector==='[data-drag]'?header:selector==='button'?button:null;}};
  handlers.pointerdown(event({target:button}));assert.equal(pushed.length,0);
  const asHandle=target('pane:4',{tagName:'BUTTON'});attached.add(asHandle);assert.equal(handleOf({contains:()=>true},asHandle).handle,'pane:4');
  assert.equal(handleOf({contains:()=>false},header),null);assert.equal(handleOf({contains:()=>true},{}),null);
  assert.equal(handleOf({contains:()=>true},target('')),null);
});
test('down is not captured when the FIFO refuses it, and nothing is reported without a .desktop',()=>{
  const handlers={};let accept=false;const pushed=[];
  const handle=target('pane:1');const root={contains:()=>true,addEventListener:(type,handler)=>{handlers[type]=handler;}};
  installPointer(root,{addEventListener(){}},{push:()=>accept,desktop:()=>({getBoundingClientRect:()=>({left:0,top:0})}),raf:()=>1,caf(){}});
  const down={button:0,pointerId:1,target:handle,clientX:1,clientY:1,preventDefault(){pushed.push('prevented');}};
  handlers.pointerdown(down);assert.deepEqual(handle.captured,[]);
  const bare={};installPointer({contains:()=>true,addEventListener:(type,handler)=>{bare[type]=handler;}},{addEventListener(){}},{push:()=>true,desktop:()=>null,raf:()=>1,caf(){}});
  bare.pointerdown(down);assert.deepEqual(handle.captured,[]);assert.deepEqual(pushed,[]);
});
test('a grabbed window follows the pointer every frame after 5 px and settles on release (R8)',()=>{
  const {handlers,attached,event,tick}=fixture();
  const win={style:{}};const header=target('pane:2',{closest(selector){return selector==='[data-drag]'?this:selector==='.window'?win:null;}});attached.add(header);
  handlers.pointerdown(event({target:header,clientX:200,clientY:100}));
  handlers.pointermove(event({target:header,clientX:202,clientY:101}));tick();
  assert.equal(win.style.translate,undefined,'no jitter under the threshold');
  handlers.pointermove(event({target:header,clientX:260,clientY:140}));tick();
  assert.equal(win.style.translate,'60px 40px');assert.equal(win.style.zIndex,'40');
  handlers.pointermove(event({target:header,clientX:300,clientY:150}));tick();assert.equal(win.style.translate,'100px 50px');
  handlers.pointerup(event({target:header,clientX:300,clientY:150}));
  assert.equal(win.style.translate,'');assert.equal(win.style.zIndex,'');
});
test('a session tab drag follows horizontally and reports the tab it is dropped on (R8)',()=>{
  const handlers={},pushed=[],frames=new Map();let next=1;const attached=new Set();
  const over={closest:s=>s==='[data-drag^="stab:"]'?{getAttribute:()=> 'stab:0'}:null};
  const root={contains:el=>attached.has(el),addEventListener:(type,handler)=>{handlers[type]=handler;}};
  const doc={addEventListener(){},elementsFromPoint:()=>[{closest:()=>tab},over]};
  installPointer(root,doc,{push:(t,node,payload)=>{pushed.push(payload);return true;},desktop:()=>({getBoundingClientRect:()=>({left:0,top:0})}),raf:cb=>{frames.set(next,cb);return next++;},caf:id=>frames.delete(id)});
  const tab=target('stab:2',{style:{}});attached.add(tab);
  const ev=extra=>({button:0,isPrimary:true,pointerId:1,target:tab,clientX:0,clientY:0,preventDefault(){},...extra});
  handlers.pointerdown(ev({clientX:300,clientY:10}));handlers.pointermove(ev({clientX:200,clientY:30}));[...frames.values()].forEach(f=>f());
  assert.equal(tab.style.translate,'-100px 0px');
  handlers.pointerup(ev({clientX:200,clientY:30}));
  assert.deepEqual(pushed.at(-1),{phase:'up',handle:'stab:2',x:200,y:30,over:'stab:0'});assert.equal(tab.style.translate,'');
});
test('a graph bubble reports graph px and a moved bubble is not also clicked (D-GDRAG31)',()=>{
  const handlers={},pushed=[],swallowed=[];
  const view={addEventListener:(type,f)=>swallowed.push(type),removeEventListener(){},setTimeout(){}};
  const root={contains:()=>true,addEventListener:(type,handler)=>{handlers[type]=handler;}};
  installPointer(root,{addEventListener(){},defaultView:view},{push:(t,node,payload)=>{pushed.push(payload);return true;},desktop:()=>({getBoundingClientRect:()=>({left:0,top:0})}),
    raf:()=>1,caf(){},graph:(el,event)=>({x:event.clientX/2,y:event.clientY/2})});
  const bubble=target('node:log:2',{tagName:'BUTTON'});
  const event=extra=>({button:0,isPrimary:true,pointerId:1,target:bubble,clientX:0,clientY:0,preventDefault(){},...extra});
  handlers.pointerdown(event({clientX:100,clientY:40}));
  assert.deepEqual(pushed[0],{phase:'down',handle:'node:log:2',x:50,y:20});
  handlers.pointermove(event({clientX:104,clientY:40}));handlers.pointerup(event({clientX:104,clientY:40}));
  assert.deepEqual(swallowed,[],'under 5 graph px it stays a click');
  handlers.pointerdown(event({clientX:100,clientY:40}));handlers.pointermove(event({clientX:140,clientY:40}));handlers.pointerup(event({clientX:140,clientY:40}));
  assert.deepEqual(swallowed,['click']);assert.equal(pushed.at(-1).x,70);
});
