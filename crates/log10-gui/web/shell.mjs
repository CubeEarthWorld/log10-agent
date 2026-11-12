import * as motion from "./motion.mjs";
import {RawInterpreter} from './dioxus-interpreter.mjs';
import {EventQueue,binaryChild} from './events.mjs';
import {Fields} from './fields.mjs';
import {FOCUSABLE,Keys,installKeys,trusted,installMenuKeys,installListKeys,installModalFocus} from './keys.mjs';
import {installPointer} from './pointer.mjs';
import {inspectDocuments,advanceReview} from './viewer.mjs';
const FRAME_LIMIT=1024*1024;
const root=document.getElementById('root'),interpreter=new RawInterpreter(),desktop=()=>root.querySelector('.desktop');
let sequence=0,closed=false,focusing=false,focusReq=0;
// Native: WebView IPC in, evaluate_script out. Browser: one ordered POST at a time in, one
// NDJSON frame stream out. The token stays in memory and leaves the address bar at once.
const browser=document.querySelector('meta[name="log10-transport"]')?.getAttribute('content')==='browser';
const transport=browser?loopback():{post:text=>window.ipc.postMessage(text),start:async()=>hello(),close(){}};
const send=message=>{if(!closed)transport.post(JSON.stringify(message));};
const stop=()=>{closed=true;fields.close();events.close();transport.close();sizes.disconnect();motion.close(root);};
const fail=()=>{send({kind:'fault'});stop();};
const fields=new Fields(send),events=new EventQueue(send,root,()=>fields.values(root),values=>fields.ready(root,values));
const keys=new Keys((t,node,payload)=>events.push(t,node,payload),()=>fields.composing!==null);
const reviewProgress=new WeakMap();
const inspect=()=>{
  const card=root.querySelector('.history .approval-card'),area=card?.querySelector('.approval-actions')?.getBoundingClientRect(),history=card?.closest('.history')?.getBoundingClientRect();
  root.querySelector('.shell')?.setAttribute('data-card-in-view',String(Boolean(area&&history&&area.top>=history.top&&area.bottom<=history.bottom)));
  if(!closed)inspectDocuments(root,(t,node)=>{if(!events.entries.some(e=>e.node===node))events.push(t,node);},reviewProgress);};
root.addEventListener('scroll',event=>{if(trusted(event))requestAnimationFrame(inspect);},true);
// The OS language first, then readiness: the first frame already uses the right language.
// Rust keeps the last report and a stale "hidden" stops every history read, so a page says what it is at
// start and again whenever a frame finds it changed (a tab shown without a visibilitychange event).
let reportedHidden=null;
const reportVisibility=()=>{if(document.hidden!==reportedHidden){reportedHidden=document.hidden;send({kind:'visibility',hidden:reportedHidden});}};
function hello(){send({kind:'locale',tag:String(navigator.language||'').slice(0,35)});reportVisibility();send({kind:'ready'});}
interpreter.loadChild=path=>binaryChild(interpreter.stack.at(-1),path);
interpreter.initialize(root,()=>{});
installPointer(root,document,{push:(t,node,payload)=>events.push(t,node,payload),desktop,raf:callback=>requestAnimationFrame(callback),caf:id=>cancelAnimationFrame(id),graph:motion.graphPoint});
installKeys(document,keys);
// Only a physical click counts: a script-dispatched click (isTrusted false) never reaches Rust, so a
// script cannot press the approval card's buttons.
root.addEventListener('click',event=>{if(closed)return;if(trusted(event)){if(advanceReview(event.target,inspect)){requestAnimationFrame(inspect);return;}events.click(event.target);}else console.warn('GUI input refused: untrusted click');});
// The key field's page-only parts (D-G21). Show/hide flips the field's type and a pressed state; it
// sends nothing. The submit (a button, or Enter in the field, physical input only) hands the value to
// the FIFO once. Leaving the box hides the key again.
const keyInput=target=>target?.closest?.('.key-form')?.querySelector('[data-secret]')||null;
const hideKey=form=>{const input=form.querySelector('[data-secret]');if(input)input.type='password';form.querySelector('[data-secret-toggle]')?.setAttribute('aria-pressed','false');};
root.addEventListener('click',event=>{
  if(closed||!trusted(event))return;
  const toggle=event.target.closest?.('[data-secret-toggle]'),submit=event.target.closest?.('[data-secret-submit]');
  if(toggle){const input=keyInput(toggle);if(input){const show=input.type==='password';input.type=show?'text':'password';toggle.setAttribute('aria-pressed',String(show));}}
  if(submit)events.secret(keyInput(submit),submit);
});
root.addEventListener('keydown',event=>{
  if(closed||event.key!=='Enter'||event.isComposing||event.keyCode===229||!trusted(event)||!event.target?.matches?.('[data-secret]'))return;
  event.preventDefault();events.secret(event.target,event.target.closest('.key-form')?.querySelector('[data-secret-submit]'));
});
root.addEventListener('focusout',event=>{const form=event.target?.closest?.('.key-form');if(form&&!form.contains(event.relatedTarget))hideKey(form);});
root.addEventListener('change',event=>{if(!closed)events.change(event.target);});
root.addEventListener('focusin',event=>{if(!closed&&!focusing)events.focus(event.target);});
root.addEventListener('input',event=>{if(!closed){fields.input(event.target,sequence);events.flush();}});
root.addEventListener('beforeinput',event=>fields.before(event));
root.addEventListener('paste',event=>fields.paste(event));
root.addEventListener('compositionstart',event=>fields.start(event.target));
root.addEventListener('compositionend',event=>{if(!closed){fields.end(event.target,sequence);events.flush();}});
root.addEventListener('dragover',event=>event.preventDefault());
root.addEventListener('drop',event=>event.preventDefault());
document.addEventListener('visibilitychange',reportVisibility);
installModalFocus(document,root);
installMenuKeys(document);
installListKeys(document);
// A focus request is dropped when the person focused something Rust has not seen yet.
function focus(request){
  if(typeof request?.key!=='string'||!Number.isSafeInteger(request.req)||request.req<=focusReq)return;
  focusReq=request.req;if(events.has('focus'))return;
  const el=root.querySelector(`[data-focus="${request.key.replace(/["\\]/g,'\\$&')}"]`);
  const top=root.querySelector('[data-overlay-top]');
  const target=el&&!el.disabled&&!el.closest('[inert]')?el:(top||root).querySelector(FOCUSABLE);
  if(!target)return;
  if(request.key.startsWith('Approval'))target.scrollIntoView({block:'nearest',inline:'nearest'});
  focusing=true;try{target.focus({preventScroll:true});}finally{focusing=false;}
}
window.__log10Edits=(next,edits,values)=>{
  if(closed||next!==sequence+1||typeof edits!=='string'||!values||typeof values!=='object'){fail();return;}
  try{
    const bytes=Uint8Array.from(atob(edits),c=>c.charCodeAt(0));
    const snapshot=motion.before(root),pinned=motion.pin(root);
    const resend=fields.apply(root,values.fields||{},()=>{if(bytes.length)interpreter.run_from_bytes(bytes);},values.rejected||{},values.applied||{});
    motion.fit(root,snapshot);motion.after(root,snapshot,matchMedia("(prefers-reduced-motion: reduce)").matches||root.querySelector(".shell")?.dataset.motion==="reduce");motion.follow(root,pinned);
    sequence=next;document.documentElement.lang=root.querySelector('.shell')?.lang||'en';observe();requestAnimationFrame(reportBrowsers);
    if(Array.isArray(values.keys))keys.set(values.keys);
    reportVisibility();
    events.consume(values.consumed);
    if(values.focus)focus(values.focus);
    events.ack(sequence);
    requestAnimationFrame(inspect);
    for(const target of resend)fields.resend(target,sequence);
  }catch(error){
    const code=({TypeError:'type',RangeError:'range',ReferenceError:'reference'})[error?.name]||'other';
    const location=error?.stack?.match(/dioxus-(?:interpreter|shell)\.mjs:(\d+):(\d+)/);
    const line=Number(location?.[1])||null,column=Number(location?.[2])||null;
    send({kind:'mutation_fault',code,line,column});stop();
  }
};
// Layout uses the measured desktop element; the first frame creates it.
let observed=null;const sizes=new ResizeObserver(([entry])=>{if(entry)send({kind:'resize',width:entry.contentRect.width,height:entry.contentRect.height});});
function observe(){const el=desktop();if(el&&el!==observed){if(observed)sizes.unobserve(observed);observed=el;sizes.observe(el);}}
let lastBrowsers='';
function reportBrowsers(){
  if(closed||!window.ipc)return;
  const views=[...root.querySelectorAll('.session-browser-viewport')].slice(0,16).map(el=>{
    const rect=el.getBoundingClientRect();return {session:el.dataset.browserSession,x:rect.x,y:rect.y,width:rect.width,height:rect.height,revision:Number(el.dataset.browserRevision)||0};
  });
  const signature=JSON.stringify(views);if(signature===lastBrowsers)return;lastBrowsers=signature;send({kind:'browser_layout',views});
}
addEventListener('resize',()=>requestAnimationFrame(reportBrowsers));
addEventListener('error',fail);addEventListener('unhandledrejection',fail);
addEventListener('pagehide',stop);
transport.start().catch(fail);

function loopback(){
  const token=new URLSearchParams(location.hash.slice(1)).get('token');history.replaceState(null,'',location.pathname);
  const headers={Authorization:`Bearer ${token}`},queue=[];let busy=false,reader=null;
  const pump=()=>{
    if(busy||closed||!queue.length)return;busy=true;
    fetch('/api',{method:'POST',headers:{...headers,'Content-Type':'application/json'},body:queue.shift(),cache:'no-store',credentials:'omit'})
      .then(response=>{busy=false;if(!response.ok)throw new Error(`rejected ${response.status}`);pump();}).catch(fail);
  };
  return {
    post(text){queue.push(text);pump();},
    close(){queue.length=0;reader?.cancel().catch(()=>{});},
    async start(){
      if(!/^[0-9a-f]{64}$/.test(token||''))throw new Error('open the connection URL shown in the terminal');
      const response=await fetch('/events',{headers,cache:'no-store',credentials:'omit'});
      if(!response.ok||!response.body)throw new Error(`events ${response.status}`);
      reader=response.body.getReader();const decoder=new TextDecoder();let partial='';
      hello();
      for(;;){
        const {done,value}=await reader.read();if(done)throw new Error('Host stream ended');
        partial+=decoder.decode(value,{stream:true});if(partial.length>FRAME_LIMIT)throw new RangeError('frame exceeds limit');
        let end;while((end=partial.indexOf('\n'))>=0){const line=partial.slice(0,end);partial=partial.slice(end+1);if(line)window.__log10Edits(...JSON.parse(line));}
      }
    },
  };
}
