import {test} from 'node:test';
import assert from 'node:assert/strict';
import {before,after,fit,close,fitScale,zoomed,zoomAt,graphPoint,ZOOM,pin,follow} from './motion.mjs';
test('enter comes from parent; moves glide; exits live outside Dioxus; reduced does nothing',()=>{
  const calls=[],ghosts=[],world={dataset:{rev:'a'}};
  const el=(id,x,parent='')=>({dataset:{node:id,parent},getBoundingClientRect:()=>({x,y:0,width:20,height:20}),animate:(frames,options)=>calls.push({id,frames,options})});
  const root={nodes:[el('p',0)],querySelectorAll(){return this.nodes;},querySelector:s=>s==='.graph-world'?world:null,ownerDocument:{getElementById:id=>{assert.equal(id,'motion-layer');return{append:g=>ghosts.push(g)};},createElement:()=>({style:{},animate:()=>({finished:Promise.resolve()}),remove(){}})}};
  const initial=before(root);root.nodes.push(el('c',100,'p'));world.dataset.rev='b';after(root,initial,false);
  assert.equal(calls[0].frames[0].translate,'-100px 0px');assert.equal(calls[0].options.duration,320);
  const previous=before(root);root.nodes=[el('p',30)];world.dataset.rev='c';after(root,previous,false);
  assert.equal(calls.at(-1).options.duration,350);assert.equal(ghosts.length,1);
  const count=calls.length;after(root,previous,true);assert.equal(calls.length,count);assert.equal(ghosts.length,1);
});
test('an unchanged graph revision costs no layout read and no animation',()=>{
  let reads=0;const world={dataset:{rev:'same'}};
  const bubble={dataset:{node:'p',parent:''},getBoundingClientRect:()=>{reads++;return{x:0,y:0,width:20,height:20};},animate:()=>assert.fail('nothing moved')};
  const root={querySelectorAll:()=>[bubble],querySelector:s=>s==='.graph-world'?world:null};
  const first=before(root);assert.equal(reads,1);
  assert.equal(before(root),first,'the cached snapshot is returned');assert.equal(reads,1);
  after(root,first,false);assert.equal(reads,1,'after() returns early');
  assert.equal(before({querySelector:()=>null}).size,0,'no graph, nothing to measure');
});
test('scrollbar and keyboard scrolling invalidate the cached screen coordinates',()=>{
  const listeners={},world={dataset:{rev:'same'},style:{}};let x=100;
  const scroll={querySelector:()=>world,addEventListener:(type,listener)=>{listeners[type]=listener;}};
  const bubble={dataset:{node:'p'},getBoundingClientRect:()=>({x,y:0,width:20,height:20})};
  const root={querySelector:()=>world,querySelectorAll:s=>s==='.graph-scroll'?[scroll]:[bubble]};
  fit(root);const first=before(root);assert.equal(first.get('p').x,100);
  x=40;listeners.scroll();
  assert.equal(before(root).get('p').x,40,'screen position follows a scroll without a graph revision');
});
test('fitScale never magnifies and keeps a margin',()=>{
  assert.equal(fitScale(1000,1000,100,100),1);
  assert.equal(fitScale(516,1000,1000,100),.5);
  assert.equal(fitScale(100,100,10000,10000),.25);
  assert.equal(fitScale(0,0,0,0),1);
});
test('replacing and closing graphs releases every retired resize target',()=>{
  const old=globalThis.ResizeObserver,targets=new Set();let created=0;
  globalThis.ResizeObserver=class{
    constructor(){created++;}
    observe(target){targets.add(target);}
    unobserve(target){targets.delete(target);}
    disconnect(){targets.clear();}
  };
  const root={nodes:[],querySelectorAll(){return this.nodes;},querySelector:()=>null};
  const scroll=()=>({querySelector:()=>null,addEventListener(){}});
  try{
    fit(root);assert.equal(created,0,'no graph needs no resize observer');
    for(let i=0;i<10_000;i++){
      root.nodes=[scroll()];fit(root);
      assert.deepEqual([...targets],root.nodes,'only the mounted graph is observed');
    }
    assert.equal(created,1,'one observer is reused across graph replacements');
    root.nodes=[];fit(root);assert.equal(targets.size,0,'closing the pane unobserves it');
    root.nodes=[scroll()];fit(root);close(root);assert.equal(targets.size,0,'transport stop disconnects it');
  }finally{close(root);globalThis.ResizeObserver=old;}
});
test('the graph fits the stage until the person zooms or pans; a double click fits again',()=>{
  const listeners={},world={style:{width:'4000px',height:'200px',zoom:''},dataset:{rev:'a'},classList:{contains:c=>c==='graph-world'}};
  const scroll={clientWidth:516,clientHeight:300,scrollLeft:0,scrollTop:0,querySelector:s=>s==='.graph-world'?world:null,addEventListener:(type,f)=>{listeners[type]=f;}};
  const root={querySelectorAll:s=>{assert.equal(s,'.graph-scroll');return [scroll];},addEventListener(){}};
  fit(root);assert.equal(world.style.zoom,'0.25');assert.equal(scroll.scrollLeft,242,'centred');
  scroll.clientWidth=16+4000;world.dataset.rev='b';fit(root);assert.equal(world.style.zoom,'1','a new revision refits an untouched graph');
  world.style.zoom='0.5';fit(root);assert.equal(world.style.zoom,'0.5','same revision, same size: left alone');
  listeners.wheel({deltaY:0,preventDefault(){}});
  scroll.clientWidth=516;world.dataset.rev='c';fit(root);assert.equal(world.style.zoom,'0.5','a touched graph is not refitted');
  listeners.dblclick({target:{classList:{contains:()=>false}}});assert.equal(world.style.zoom,'0.5','only the background refits');
  listeners.dblclick({target:world});assert.equal(world.style.zoom,'0.25');
});
test('wheel zoom is bounded, and the graph point under the pointer stays under it (D-GDRAG31)',()=>{
  assert.ok(zoomed(1,-100)>1&&zoomed(1,100)<1,'wheel up zooms in');
  assert.equal(zoomed(1,-1e6),ZOOM.max);assert.equal(zoomed(1,1e6),ZOOM.min);assert.equal(zoomed(1,NaN),1);
  assert.ok(Math.abs(zoomed(1,-3,1)-zoomed(1,-48))<1e-9,'line deltas count as 16 px');
  // A world at layout offset 50 inside a scroller at screen 100, scrolled by 30.
  const scroll={scrollLeft:30,scrollTop:0};const world={style:{zoom:''},offset:50,
    getBoundingClientRect(){return {left:100+this.offset-scroll.scrollLeft,top:20-scroll.scrollTop};}};
  const pointer={clientX:220,clientY:80,deltaY:-200,deltaMode:0};
  const u=(pointer.clientX-world.getBoundingClientRect().left)/1;
  assert.equal(zoomAt(scroll,world,pointer),true);
  const z=Number(world.style.zoom),box=world.getBoundingClientRect();
  assert.ok(z>1&&z<=ZOOM.max);
  assert.ok(Math.abs(box.left+u*z-pointer.clientX)<1e-9,'anchored horizontally');
  assert.deepEqual(graphPoint({closest:()=>world},pointer),{x:(220-box.left)/z,y:(80-box.top)/z},'bubble drags read unzoomed graph px');
  assert.ok(Math.abs(graphPoint({closest:()=>world},pointer).x-u)<1e-9,'the same graph point before and after the zoom');
  world.style.zoom=String(ZOOM.max);assert.equal(zoomAt(scroll,world,pointer),false,'nothing past the bound');
});
test('the wheel never reaches the WebView page zoom, and the empty background pans',()=>{
  const listeners={},world={style:{width:'100px',height:'100px'},dataset:{rev:'a'},classList:{contains:c=>c==='graph-world'},getBoundingClientRect:()=>({left:0,top:0})};
  const scroll={clientWidth:100,clientHeight:100,scrollLeft:0,scrollTop:0,
    querySelector:s=>s==='.graph-world'?world:null,addEventListener:(type,f,options)=>{listeners[type]={f,options};},setPointerCapture(){}};
  fit({querySelectorAll:()=>[scroll]});scroll.scrollLeft=40;scroll.scrollTop=40;
  assert.equal(listeners.wheel.options.passive,false);
  let prevented=0;listeners.wheel.f({ctrlKey:true,deltaY:-10,clientX:0,clientY:0,preventDefault(){prevented++;}});assert.equal(prevented,1);
  scroll.scrollLeft=40;scroll.scrollTop=40;
  listeners.pointerdown.f({button:0,target:{classList:{contains:()=>false}},pointerId:1,clientX:0,clientY:0});
  listeners.pointermove.f({pointerId:1,clientX:5,clientY:5});assert.equal(scroll.scrollLeft,40,'a bubble press is not a pan');
  listeners.pointerdown.f({button:0,target:world,pointerId:2,clientX:100,clientY:100});
  listeners.pointermove.f({pointerId:2,clientX:90,clientY:70});assert.deepEqual([scroll.scrollLeft,scroll.scrollTop],[50,70]);
  listeners.pointerup.f({pointerId:2});listeners.pointermove.f({pointerId:2,clientX:0,clientY:0});assert.equal(scroll.scrollLeft,50,'released');
});
test('the log sticks to the bottom for new conversations, own messages and followers, never for a person who scrolled up',()=>{
  const log={scrollHeight:1000,scrollTop:590,clientHeight:400,dataset:{session:'a'},hidden:false,users:['u1'],querySelectorAll(){return this.users;}};
  const root={querySelector:s=>{assert.equal(s,'.history');return log;}};
  const at=pin(root);log.scrollHeight=1300;follow(root,at);assert.equal(log.scrollTop,1300,'at the bottom: follow the growth');
  log.scrollTop=100;const away=pin(root);log.scrollHeight=1600;follow(root,away);assert.equal(log.scrollTop,100,'scrolled up: left alone');
  const sending=pin(root);log.users=['u1','u2'];log.scrollHeight=1700;follow(root,sending);assert.equal(log.scrollTop,1700,'own message: jump to it');
  log.scrollTop=0;const tab=pin(root);log.dataset={session:'b'};log.scrollHeight=2000;follow(root,tab);assert.equal(log.scrollTop,2000,'another conversation opens at its latest row');
  const fresh=pin({querySelector:()=>null});log.scrollTop=0;follow(root,fresh);assert.equal(log.scrollTop,2000,'a new log element opens at the bottom');
});
test('while dragging the held bubble follows the pointer and the pushed ones glide from where they are drawn',()=>{
  const calls=[],world={dataset:{rev:'a',dragging:'true',held:'h'}};
  const el=(id,x)=>({dataset:{node:id,parent:''},getBoundingClientRect:()=>({x,y:0,width:20,height:20}),animate:(frames,options)=>calls.push({id,frames,options})});
  const root={nodes:[el('h',0),el('o',100)],querySelectorAll(){return this.nodes;},querySelector:s=>s==='.graph-world'?world:null,ownerDocument:{getElementById:()=>null}};
  const previous=before(root);root.nodes=[el('h',40),el('o',160)];world.dataset.rev='b';after(root,previous,false);
  assert.deepEqual(calls.map(c=>c.id),['o'],'the held bubble is not animated');
  assert.equal(calls[0].frames[0].translate,'-60px 0px');assert.equal(calls[0].options.duration,180);
  const n=calls.length;world.dataset.rev='c';after(root,previous,true);assert.equal(calls.length,n,'reduced motion jumps');
});
test('glides use local pixels so their first frame matches the screen position at every zoom',()=>{
for(const z of [.25,.5,1,2.5]){
const calls=[],world={style:{zoom:String(z)},dataset:{rev:'a'}};let x=100;
const bubble={dataset:{node:'b'},getBoundingClientRect:()=>({x,y:0,width:20*z,height:20*z}),animate:frames=>calls.push(frames)};
const root={querySelectorAll:()=>[bubble],querySelector:()=>world,ownerDocument:{getElementById:()=>null}};
const previous=before(root);x=160;world.dataset.rev='b';after(root,previous,false);
assert.equal(x+parseFloat(calls[0][0].translate)*z,100,`no first-frame jump at zoom ${z}`);
}
});
test('dragging preserves the camera across frame growth, negative origins, and release until explicitly fitted',()=>{
let reads=0;const listeners={},scroll={clientWidth:516,clientHeight:300,scrollLeft:0,scrollTop:0,
addEventListener:(type,listener)=>{listeners[type]=listener;},querySelector:()=>world,getBoundingClientRect:()=>({left:10,top:20})};
const world={style:{width:'400px',height:'200px'},dataset:{rev:'a',originX:'0',originY:'0'},closest:()=>scroll,
classList:{contains:c=>c==='graph-world'},getBoundingClientRect(){
reads++;
const z=Number(this.style.zoom)||1,[x=0,y=0]=(this.style.translate||'').split(' ').map(v=>parseFloat(v)||0);
return{left:10+Math.max(0,(516-parseFloat(this.style.width)*z)/2)-scroll.scrollLeft+x*z,top:20+y*z};
}};
const root={querySelector:()=>world,querySelectorAll:s=>s==='.graph-scroll'?[scroll]:[]};
fit(root);const initial=before(root).camera;
for(const [width,min,dragging] of [[1000,0,true],[1500,-500,true],[400,0,false]]){
const previous=before(root);world.style.width=`${width}px`;world.dataset.originX=String(min);world.dataset.rev+='b';
if(dragging)world.dataset.dragging='true';else delete world.dataset.dragging;
fit(root,previous);
assert.equal(world.style.zoom,'1','a bubble move cannot refit the camera');
assert.equal(before(root).camera.x,initial.x,'the graph origin stays at the same viewport point');
}
const stable=before(root),readCount=reads;fit(root,stable);assert.equal(reads,readCount,'unchanged streaming frames do not read camera geometry');
listeners.dblclick({target:world});assert.equal(world.style.translate,'','explicit fit resets the camera offset');
});
test('a second drag continues from the visible mid-glide position and replaces the old animation',()=>{
  const active=new Set(),world={dataset:{rev:'a',dragging:'true',held:'h'},getAnimations:()=>[...active]},calls=[];
  let x=100,offset=0,cancelled=0;
  const bubble={dataset:{node:'o',parent:''},
    getBoundingClientRect:()=>({x:x+offset,y:0,width:20,height:20}),
    animate(frames,options){
      calls.push(frames);offset=parseFloat(frames[0].translate);
      const animation={id:options.id,cancel(){active.delete(this);cancelled++;offset=0;}};
      active.add(animation);return animation;
    }};
  const root={querySelectorAll:()=>[bubble],querySelector:()=>world,ownerDocument:{getElementById:()=>null}};
  const first=before(root);x=160;world.dataset.rev='b';after(root,first,false);
  offset=-30;const midway=before(root);
  assert.equal(midway.get('o').x,130,'the screen position includes the unfinished glide');
  x=220;world.dataset.rev='c';after(root,midway,false);
  assert.equal(cancelled,1,'the previous animation cannot keep affecting the target geometry');
  assert.equal(calls.at(-1)[0].translate,'-90px 0px','the second glide starts exactly at 130');
  active.add({id:'breathe',cancel:()=>assert.fail('the status animation belongs to CSS')});
  close(root);assert.equal(cancelled,2,'closing cancels the remaining glide');
  const settled=before(root);assert.equal(settled.get('o').x,220);
  assert.equal(before(root),settled,'settled geometry is cached again');
});
