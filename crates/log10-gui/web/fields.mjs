// Declared text fields (`data-field="<id>"`, design R2 M3): typing delivery, IME composition, input
// limits and selection/dirty reconciliation. The accepted text belongs to Rust; this only delivers.
import {INPUT_BYTES,fits,utf8Bytes} from './input-limits.mjs';
export {INPUT_BYTES,fits};
export const BATCH_FIELDS=4;
export const fieldOf=target=>{const id=target?.getAttribute?.('data-field');return typeof id==='string'&&id?id:null;};
export const fieldSelector=id=>`[data-field="${id.replace(/["\\]/g,'\\$&')}"]`;
export const fieldLimit=target=>['folder-path','palette','catalog-search','custom-url','model-filter'].includes(fieldOf(target))?1024:fieldOf(target)==='session-name'?256:INPUT_BYTES;
export function insertionFits(target,text){
  return utf8Bytes(target.value.slice(0,target.selectionStart)+text+target.value.slice(target.selectionEnd))<=fieldLimit(target);
}
// dirty: field element -> {seq: sequence of the last send, tries: blind resends since the last input}.
export class Fields{
  constructor(send){this.send=send;this.dirty=new Map();this.valid=new WeakMap();this.known=new Map();this.seen=new WeakSet();this.composing=null;this.edit=0;}
  close(){this.dirty.clear();this.known.clear();this.composing=null;this.edit=0;}
  remember(target){this.valid.set(target,{value:target.value,start:target.selectionStart,end:target.selectionEnd});}
  rejected(){this.send({kind:'input_rejected',reason:'limit'});}
  before(event){
    if(this.composing||fieldOf(event.target)===null||!event.inputType?.startsWith('insert')||typeof event.data!=='string')return;
    if(!insertionFits(event.target,event.data)){event.preventDefault();this.rejected();}
  }
  paste(event){
    if(fieldOf(event.target)===null)return;
    const text=event.clipboardData?.getData('text/plain');
    if(typeof text==='string'&&!insertionFits(event.target,text)){event.preventDefault();this.rejected();}
  }
  start(target){
    if(fieldOf(target)===null)return;
    this.remember(target);this.composing=target;
    if(!this.dirty.has(target))this.dirty.set(target,{seq:-1,tries:0});
  }
  end(target,sequence){
    if(fieldOf(target)===null)return;
    this.composing=null;this.input(target,sequence,true);
  }
  // One send per field and sequence unless forced: later typing rides on the reconciliation after the frame.
  input(target,sequence,force=false){
    if(fieldOf(target)===null)return;
    const entry=this.dirty.get(target)||{seq:-1,tries:0};
    this.dirty.set(target,entry);entry.tries=0;entry.edit=++this.edit;
    if(this.composing===target)return;
    if(utf8Bytes(target.value)>fieldLimit(target)){
      const valid=this.valid.get(target)||{value:'',start:0,end:0};
      target.value=valid.value;target.setSelectionRange?.(valid.start,valid.end);this.rejected();
    }else this.remember(target);
    if(entry.seq!==sequence||force)this.resend(target,sequence);
  }
  resend(target,sequence){
    const field=fieldOf(target),entry=this.dirty.get(target);
    if(field===null||!fits(target.value))return;
    if(entry)entry.seq=sequence;
    this.send({kind:'field',sequence,field,value:target.value,edit:entry?.edit||0});
  }
  // Dirty values for the next batch: at most BATCH_FIELDS, summed decoded bytes within INPUT_BYTES.
  values(root){
    const out=[];let bytes=0;
    for(const target of this.dirty.keys()){
      const field=fieldOf(target),size=utf8Bytes(target.value);
      if(this.composing===target||!root.contains(target)||out.some(old=>old.field===field)||out.length>=BATCH_FIELDS||bytes+size>INPUT_BYTES)continue;
      bytes+=size;out.push({field,value:target.value,edit:this.dirty.get(target)?.edit||0});
    }
    return out;
  }
  ready(root,values){return [...this.dirty.keys()].every(target=>!root.contains(target)||(this.composing!==target&&values.some(value=>value.field===fieldOf(target)&&value.value===target.value)));}
  release(target){this.dirty.delete(target);if(this.composing===target)this.composing=null;}
  // `values`: field id -> accepted text, or null to release. Returns the targets to send again.
  // `applied`: field id -> newest page edit Rust took in. The page's own text wins only when typed past
  // it; otherwise Rust's value is newer (Enter sends in the same batch and clears the text it just read).
  apply(root,values,mutate,rejected={},applied={}){
    const pending=[...this.dirty.keys()].map(target=>({target,value:target.value,start:target.selectionStart,end:target.selectionEnd}));
    mutate();
    const resend=[],touched=new Set();
    for(const [id,accepted] of Object.entries(values)){
      if(accepted===null)this.known.delete(id);
      const target=root.querySelector(fieldSelector(id));if(!target)continue;
      if(accepted===null){this.release(target);continue;}
      if(typeof accepted!=='string')continue;
      touched.add(target);this.seen.add(target);this.known.set(id,accepted);
      const saved=pending.find(saved=>saved.target===target);
      const edit=this.dirty.get(target)?.edit,older=applied[id]!==undefined&&applied[id]>=edit;
      if(saved&&rejected[id]!==edit&&!older&&(saved.value!==accepted||this.composing===target)){
        if(target.value!==saved.value)target.value=saved.value;
        if(typeof saved.start==='number'&&(target.selectionStart!==saved.start||target.selectionEnd!==saved.end))target.setSelectionRange(saved.start,saved.end);
        if(this.composing!==target)resend.push(target);
      }else{
        const reset=saved&&rejected[id]===this.dirty.get(target)?.edit;
        this.dirty.delete(target);
        if(reset)this.dirty.set(target,{seq:-1,tries:0,edit:++this.edit});
        if(target.value!==accepted)target.value=accepted;
        this.remember(target);
        if(reset)resend.push(target);
      }
    }
    // Pending text no frame echoed may have been dropped by Rust (frame in flight): one blind resend.
    for(const {target} of pending){
      const entry=this.dirty.get(target);
      if(entry&&!touched.has(target)&&root.contains(target)&&this.composing!==target&&entry.tries<1){entry.tries++;resend.push(target);}
    }
    // A field element created without a value takes the last accepted text of its id.
    for(const target of root.querySelectorAll?.('[data-field]')||[]){
      if(this.seen.has(target))continue;
      this.seen.add(target);
      const text=this.known.get(fieldOf(target));
      if(typeof text==='string'&&target.value!==text){target.value=text;this.remember(target);}
    }
    for(const target of this.dirty.keys())if(!root.contains(target))this.release(target);
    return resend;
  }
}
