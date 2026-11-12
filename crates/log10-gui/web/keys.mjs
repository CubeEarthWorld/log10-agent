// Key interception (design R2 M3/M6): Rust declares the chords it wants; everything else is untouched.
// Chord text: modifiers in order Ctrl,Alt,Shift,Meta, then `KeyboardEvent.key` (ASCII letters upper-cased).
export const FOCUSABLE='a[href],button:not([disabled]),input:not([disabled]),select:not([disabled]),textarea:not([disabled]),[tabindex]:not([tabindex="-1"])';
const normal=text=>text.replace(/(^|\+)([a-z])$/,(_,head,key)=>head+key.toUpperCase());
export const chordOf=event=>[event.ctrlKey&&'Ctrl',event.altKey&&'Alt',event.shiftKey&&'Shift',event.metaKey&&'Meta',event.key].filter(Boolean).join('+');
// A synthetic event (dispatchEvent from a script) has isTrusted false; only physical input is relayed.
export const trusted=event=>event.isTrusted!==false;
export class Keys{
  constructor(push,composing=()=>false){this.push=push;this.composing=composing;this.chords=new Map();}
  set(chords){this.chords=new Map(chords.filter(chord=>typeof chord==='string'&&chord).map(chord=>[normal(chord),chord]));}
  handle(event){
    if(!trusted(event)){console.warn('GUI input refused: untrusted key');return false;}
    if(event.isComposing||event.keyCode===229||this.composing())return false;
    // Rust's chord list lags the page: Enter pressed right after focusing (or creating) a composer
    // would insert a newline. Composer send/steer is therefore always intercepted there; the ordered
    // focus event ahead of it tells Rust the scope, and Rust still decides.
    const composer=['Enter','Ctrl+Enter'].includes(chordOf(event))&&/^(Composer\(|CommandChatInput)/.test(event.target?.getAttribute?.('data-focus')||'')&&event.target?.matches?.('textarea');
    if(!this.chords.size&&!composer)return false;
    if(!event.ctrlKey&&!event.altKey&&!event.metaKey&&event.key?.length===1&&event.target?.closest?.('textarea,input:not([type=checkbox],[type=radio],[type=button]),[contenteditable]'))return false;
    const chord=this.chords.get(normal(chordOf(event)))??(composer?chordOf(event):undefined);
    if(chord===undefined)return false;
    event.preventDefault();
    if(!event.repeat)this.push('key',null,{chord});
    return true;
  }
}
export function installKeys(doc,keys){doc.addEventListener('keydown',event=>{keys.handle(event);},true);}
// inert excludes background controls; wrapping is still required on every browser.
export function installModalFocus(doc,root){
  doc.addEventListener('keydown',event=>{
    const top=event.key==='Tab'&&!event.isComposing&&root.querySelector('[data-overlay-top] .modal');
    // The approval card above a dialog is part of its Tab ring: it must stay reachable by keyboard.
    const controls=top&&[...top.querySelectorAll(FOCUSABLE),...(root.querySelector('.approval-dock')?.querySelectorAll(FOCUSABLE)||[])].filter(el=>el.tabIndex>=0&&el.getClientRects().length&&!el.closest('[inert]'));
    const next=top&&wrapTab(controls,doc.activeElement,event.shiftKey);
    if(next){event.preventDefault();next.focus();}
  },true);
}
// Fallback without `inert`: Tab and Shift+Tab wrap inside the top overlay. Returns the element to focus, or null.
export function wrapTab(list,active,shift){
  if(!list.length)return null;
  const at=list.indexOf(active);
  if(at<0)return shift?list.at(-1):list[0];
  if(!shift&&at===list.length-1)return list[0];
  return shift&&at===0?list.at(-1):null;
}
// A list of choices (the catalog, a provider's models, the model picker) is walked with the arrow
// keys inside its `[data-listnav-scope]` (or the picker): the scope holds one `[data-listnav]` list and may hold a search box: Down enters at the first row (from the search box
// too) and goes on, Up goes back and, from the first row, returns to the search box; Home and End
// jump while a row has focus. Tab and Enter keep their ordinary meaning. Returns the element to
// focus, or null. `input` is the search box of the same scope, if any.
export function listStep(items,active,key,input=null){
  if(!items.length)return null;
  const at=items.indexOf(active);
  switch(key){
    case 'ArrowDown':return items[Math.min(at+1,items.length-1)];
    case 'ArrowUp':return at>0?items[at-1]:(at===0?input:null);
    case 'Home':return at>=0?items[0]:null;
    case 'End':return at>=0?items.at(-1):null;
    default:return null;
  }
}
export const LIST_ITEMS='.choice:not([disabled]),.switch:not([disabled])';
export function installListKeys(doc){
  doc.addEventListener('keydown',event=>{
    if(event.isComposing||event.ctrlKey||event.altKey||event.metaKey||event.shiftKey||!trusted(event))return;
    const scope=event.target?.closest?.('[data-listnav-scope],.picker');
    const list=scope?.querySelector('[data-listnav]');
    if(!list)return;
    const next=listStep([...list.querySelectorAll(LIST_ITEMS)],doc.activeElement,event.key,scope.querySelector('[data-listnav-input]'));
    if(next){event.preventDefault();next.focus();}
  },true);
}
// A menu (the pane-header menu) moves focus with the arrow keys, Home and End; Tab leaves it and
// Escape is Rust's (it closes the menu and returns focus). Returns the item to focus, or null.
export function menuStep(items,active,key){
  if(!items.length)return null;
  const at=items.indexOf(active);
  switch(key){
    case 'ArrowDown':return items[(at+1)%items.length];
    case 'ArrowUp':return items[(at<=0?items.length:at)-1];
    case 'Home':return items[0];
    case 'End':return items.at(-1);
    default:return null;
  }
}
export function installMenuKeys(doc){
  doc.addEventListener('keydown',event=>{
    const menu=!event.isComposing&&!event.ctrlKey&&!event.altKey&&!event.metaKey&&event.target?.closest?.('.pane-menu');
    const next=menu&&menuStep([...menu.querySelectorAll('.menu-item:not([disabled])')],doc.activeElement,event.key);
    if(next){event.preventDefault();next.focus();}
  },true);
}
