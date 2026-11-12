// The ordered page FIFO (design R2 M1): user events hold DOM nodes; ids are resolved only right
// after a frame was applied or when no batch is awaiting its consumption. Rust owns acceptance.
import {SECRET_BYTES,utf8Bytes} from './input-limits.mjs';
export const FIFO_EVENTS=32,CHANGE_BYTES=1024;
export function elementId(root,node){
  if(!node||!root.contains(node))return null;
  const id=node.getAttribute?.('data-dioxus-id');
  return typeof id==='string'&&/^\d+$/.test(id)&&Number(id)<=0xffffffff?Number(id):null;
}
export function idTarget(root,target){
  const el=target?.closest?.('[data-dioxus-id]');
  return el&&el!==root&&root.contains(el)?el:null;
}
export function changeValue(el){
  if(el.tagName==='SELECT')return String(el.value);
  if(el.tagName!=='INPUT')return null;
  return el.type==='checkbox'?String(Boolean(el.checked)):el.type==='radio'?String(el.value):null;
}
// Dioxus 0.7.10 native.ts loadChild(array), under its Apache-2.0 option.
export function binaryChild(root,path){
  if(!(path instanceof Uint8Array)||path.length>16)throw new RangeError('invalid binary DOM path');
  let node=root;
  for(const index of path){node=node?.childNodes[index];if(!node)throw new RangeError('missing binary DOM node');}
  if(!node)throw new RangeError('missing binary DOM root');
  return node;
}
export class EventQueue{
  constructor(send,root,fields=()=>[],ready=()=>true){this.send=send;this.root=root;this.fields=fields;this.ready=ready;this.entries=[];this.batch=0;this.sequence=0;}
  has(t){return this.entries.some(entry=>entry.t===t);}
  push(t,node,payload={}){
    // Capture the displayed request now, never when a queued event is later resent.
    if(t==='click'||t==='key'){
      const nonce=this.root.querySelector?.('[data-approval-nonce]')?.getAttribute('data-approval-nonce');
      if(nonce)payload={...payload,nonce};
    }
    const last=this.entries.at(-1);
    if(t==='pointer'&&payload.phase==='move'&&last?.t==='pointer'&&!last.batch&&last.payload.phase==='move'&&last.payload.handle===payload.handle){last.payload=payload;return true;}
    if(this.entries.length>=FIFO_EVENTS){this.send({kind:'input_rejected',reason:'queue'});return false;}
    this.entries.push({t,node,payload,batch:0});this.flush();return true;
  }
  click(target){const el=idTarget(this.root,target);if(el&&!el.disabled)this.push('click',el);}
  // The key field (D-G21): read once, on a physical submit; the field is emptied and hidden again at
  // once and the value rides this ordered FIFO as one `secret` entry until Rust consumes it (ACK). It is
  // never a declared field, an attribute, a log line or an error text, and a stale form drops it.
  secret(input,submit){
    if(!input||input.disabled||submit?.disabled)return false;
    const value=input.value,form=Number(input.getAttribute('data-secret'));
    if(!value||!Number.isSafeInteger(form))return false;
    if(utf8Bytes(value)>SECRET_BYTES){this.send({kind:'input_rejected',reason:'limit'});return false;}
    if(this.entries.length>=FIFO_EVENTS){this.send({kind:'input_rejected',reason:'queue'});return false;}
    input.value='';input.type='password';
    return this.push('secret',input,{form,value});
  }
  close(){this.entries.length=0;}
  focus(target){const el=idTarget(this.root,target);if(el)this.push('focus',el);}
  change(target){
    const el=idTarget(this.root,target),value=el?changeValue(el):null;
    if(value===null)return;
    if(utf8Bytes(value)>CHANGE_BYTES){this.send({kind:'input_rejected',reason:'limit'});return;}
    this.push('change',el,{value});
  }
  // Resolve ids now; entries whose node is gone are dropped and counted. Survivors get a new batch number.
  build(){
    let stale=0,barrier=false;const events=[],fields=this.fields(),ready=this.ready(fields),batch=this.batch+1;
    const depends=entry=>entry.t==='key'?/^(Ctrl\+)?Enter$/.test(entry.payload.chord):entry.t==='secret'||entry.t==='click'&&Boolean(entry.node?.getAttribute?.('data-input-dependency'));
    this.entries=this.entries.filter(entry=>{
      const el=entry.node===null?undefined:elementId(this.root,entry.node);
      if(el===null){stale++;return false;}
      if(!ready&&depends(entry))barrier=true;
      const emergency=entry.t==='key'&&entry.payload.chord==='Escape'||entry.t==='click'&&/^(Stop\(|CommandCancel)/.test(entry.node?.getAttribute?.('data-focus')||'');
      if(barrier&&!emergency){entry.batch=0;return true;}
      entry.batch=batch;
      events.push(el===undefined?{t:entry.t,...entry.payload}:{t:entry.t,el,...entry.payload});return true;
    });
    if(!events.length&&!fields.length)return {stale};
    this.batch=batch;
    return {stale,batch,events,...(fields.length?{fields}:{})};
  }
  report(stale){if(stale)this.send({kind:'stale_events',count:Math.min(stale,FIFO_EVENTS)});}
  // Nothing is sent while a batch awaits its consumption; the next frame's ACK carries everything left.
  flush(){
    if(!this.sequence||this.entries.some(entry=>entry.batch))return;
    const {stale,...batch}=this.build();
    if(batch.batch)this.send({kind:'events',sequence:this.sequence,...batch});
    this.report(stale);
  }
  consume(consumed){
    const done=Number.isSafeInteger(consumed)?consumed:0;
    this.entries=this.entries.filter(entry=>!(entry.batch&&entry.batch<=done));
  }
  ack(sequence){
    this.sequence=sequence;
    const {stale,...batch}=this.build();
    this.send(batch.batch?{kind:'ack',sequence,...batch}:{kind:'ack',sequence});
    this.report(stale);
  }
}
