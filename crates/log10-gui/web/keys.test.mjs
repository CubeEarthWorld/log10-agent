import assert from 'node:assert/strict';
import {test} from 'node:test';
import {Keys,chordOf,installKeys,installListKeys,listStep,menuStep,trusted,wrapTab} from './keys.mjs';
const press=(key,extra={})=>({key,ctrlKey:false,altKey:false,shiftKey:false,metaKey:false,isComposing:false,repeat:false,prevented:false,preventDefault(){this.prevented=true;},...extra});
function fixture(composing=()=>false){const queued=[],keys=new Keys((t,node,payload)=>queued.push({t,node,...payload}),composing);return {keys,queued};}
test('chords list modifiers in the order Ctrl,Alt,Shift,Meta then the key',()=>{
  assert.equal(chordOf(press('Enter',{metaKey:true,shiftKey:true,ctrlKey:true,altKey:true})),'Ctrl+Alt+Shift+Meta+Enter');
  assert.equal(chordOf(press(',',{ctrlKey:true})),'Ctrl+,');assert.equal(chordOf(press('F6')),'F6');
});
test('the set is replaced by every list; only declared chords are intercepted and queued',()=>{
  const {keys,queued}=fixture();
  const enter=press('Enter');assert.equal(keys.handle(enter),false);assert.equal(enter.prevented,false);
  keys.set(['Escape','Ctrl+Enter','Ctrl+,','F6','ArrowLeft','Ctrl+K']);
  for(const [key,extra] of [['Escape',{}],['Enter',{ctrlKey:true}],[',',{ctrlKey:true}],['F6',{}],['ArrowLeft',{}],['k',{ctrlKey:true}],['K',{ctrlKey:true}]]){
    const event=press(key,extra);assert.equal(keys.handle(event),true,`${key}`);assert.equal(event.prevented,true);
  }
  assert.deepEqual(queued.map(item=>item.chord),['Escape','Ctrl+Enter','Ctrl+,','F6','ArrowLeft','Ctrl+K','Ctrl+K']);
  assert.ok(queued.every(item=>item.t==='key'&&item.node===null));
  keys.set(['F1']);for(const event of [press('Escape'),press('F6')])assert.equal(keys.handle(event),false);
  keys.set([]);assert.equal(keys.handle(press('F1')),false);
  keys.set(['F1',3,'']);assert.equal(keys.chords.size,1);
});
test('IME composition is never intercepted',()=>{
  let composing=false;const {keys,queued}=fixture(()=>composing);keys.set(['Enter','Escape']);
  for(const event of [press('Enter',{isComposing:true}),press('Enter',{keyCode:229}),press('Escape',{isComposing:true})]){assert.equal(keys.handle(event),false);assert.equal(event.prevented,false);}
  composing=true;const event=press('Enter');assert.equal(keys.handle(event),false);assert.equal(event.prevented,false);
  assert.equal(queued.length,0);composing=false;assert.equal(keys.handle(press('Enter')),true);
});
test('Shift+Enter passes through (a newline in the textarea) unless it is declared',()=>{
  const {keys,queued}=fixture();keys.set(['Enter','Ctrl+Enter']);
  const newline=press('Enter',{shiftKey:true});assert.equal(keys.handle(newline),false);assert.equal(newline.prevented,false);
  keys.set(['Shift+Enter']);const declared=press('Enter',{shiftKey:true});assert.equal(keys.handle(declared),true);assert.equal(queued.at(-1).chord,'Shift+Enter');
});
test('auto-repeat is swallowed without flooding the FIFO',()=>{
  const {keys,queued}=fixture();keys.set(['Enter']);
  const event=press('Enter',{repeat:true});assert.equal(keys.handle(event),true);assert.equal(event.prevented,true);assert.equal(queued.length,0);
});
test('installKeys listens on the document in the capture phase',()=>{
  const seen=[],doc={addEventListener:(type,handler,capture)=>seen.push({type,handler,capture})};
  const {keys,queued}=fixture();keys.set(['Escape']);installKeys(doc,keys);
  assert.equal(seen[0].type,'keydown');assert.equal(seen[0].capture,true);seen[0].handler(press('Escape'));assert.equal(queued.length,1);
});
test('without inert Tab and Shift+Tab wrap inside the overlay',()=>{
  const [a,b,c]=[{},{},{}],list=[a,b,c];
  assert.equal(wrapTab(list,c,false),a);assert.equal(wrapTab(list,a,true),c);
  assert.equal(wrapTab(list,b,false),null);assert.equal(wrapTab(list,b,true),null);
  assert.equal(wrapTab(list,{},false),a,'focus outside comes back in');assert.equal(wrapTab(list,{},true),c);assert.equal(wrapTab([],a,false),null);
});
test('a menu moves focus with the arrows and wraps; other keys are left alone',()=>{
  const [a,b,c]=[{},{},{}],items=[a,b,c];
  assert.equal(menuStep(items,a,'ArrowDown'),b);assert.equal(menuStep(items,c,'ArrowDown'),a);
  assert.equal(menuStep(items,a,'ArrowUp'),c);assert.equal(menuStep(items,c,'ArrowUp'),b);
  assert.equal(menuStep(items,{},'ArrowDown'),a,'focus outside enters at the first item');assert.equal(menuStep(items,{},'ArrowUp'),c);
  assert.equal(menuStep(items,b,'Home'),a);assert.equal(menuStep(items,b,'End'),c);
  assert.equal(menuStep(items,b,'Enter'),null);assert.equal(menuStep(items,b,'Tab'),null);assert.equal(menuStep([],a,'ArrowDown'),null);
});

test('a list is walked with the arrows from the search box, never wraps and returns to the box from the first row',()=>{
  const [a,b,c]=[{},{},{}],items=[a,b,c],box={};
  assert.equal(listStep(items,box,'ArrowDown',box),a,'Down from the search box enters at the first row');
  assert.equal(listStep(items,a,'ArrowDown',box),b);assert.equal(listStep(items,c,'ArrowDown',box),c,'the last row stays');
  assert.equal(listStep(items,c,'ArrowUp',box),b);assert.equal(listStep(items,a,'ArrowUp',box),box,'Up from the first row returns to the search box');
  assert.equal(listStep(items,a,'ArrowUp',null),null,'no search box, nowhere to go');assert.equal(listStep(items,box,'ArrowUp',box),null,'Up in the box is the caret');
  assert.equal(listStep(items,b,'Home',box),a);assert.equal(listStep(items,b,'End',box),c);assert.equal(listStep(items,box,'End',box),null,'End in the box moves the caret');
  for(const key of ['Enter','Tab','a',' '])assert.equal(listStep(items,b,key,box),null,key);assert.equal(listStep([],a,'ArrowDown',box),null);
});
test('the list keys act inside a scope, skip disabled rows and leave IME and modified keys alone',()=>{
  const seen=[];const doc={addEventListener:(type,handler,capture)=>seen.push({type,handler,capture}),activeElement:null};
  installListKeys(doc);assert.equal(seen[0].type,'keydown');assert.equal(seen[0].capture,true);
  const rows=[{focus(){doc.activeElement=this;}},{focus(){doc.activeElement=this;}}],box={focus(){doc.activeElement=this;}};
  const list={querySelectorAll:selector=>{assert.ok(selector.includes(':not([disabled])'));return rows;}};
  const scope={querySelector:selector=>selector==='[data-listnav]'?list:selector==='[data-listnav-input]'?box:null};
  const event=(key,extra={})=>({key,target:{closest:selector=>/listnav-scope/.test(selector)?scope:null},isComposing:false,ctrlKey:false,altKey:false,metaKey:false,shiftKey:false,prevented:false,preventDefault(){this.prevented=true;},...extra});
  doc.activeElement=box;const down=event('ArrowDown');seen[0].handler(down);assert.equal(down.prevented,true);assert.equal(doc.activeElement,rows[0]);
  seen[0].handler(event('ArrowUp'));assert.equal(doc.activeElement,box);
  for(const extra of [{isComposing:true},{ctrlKey:true},{shiftKey:true},{isTrusted:false}]){doc.activeElement=box;const blocked=event('ArrowDown',extra);seen[0].handler(blocked);assert.equal(blocked.prevented,false);assert.equal(doc.activeElement,box);}
  const outside=event('ArrowDown',{target:{closest:()=>null}});seen[0].handler(outside);assert.equal(outside.prevented,false);
});

test('a script-dispatched key or click (isTrusted false) is never relayed; real input and test doubles are',()=>{
  const {keys,queued}=fixture();keys.set(['a','Escape']);
  const forged=press('a',{isTrusted:false});assert.equal(keys.handle(forged),false);assert.equal(forged.prevented,false);assert.equal(queued.length,0);
  assert.equal(trusted({isTrusted:false}),false);assert.equal(trusted({isTrusted:true}),true);assert.equal(trusted({}),true);
  assert.equal(keys.handle(press('a',{isTrusted:true})),true);assert.equal(queued.length,1);
});
test('plain letters typed into a text field are never intercepted, even while approval chords are active (R8 item 10)',()=>{
  const {keys,queued}=fixture();keys.set(['A','O','D','Ctrl+K']);
  const field=selector=>({closest:s=>s.includes(selector)?{}:null});
  for(const [target,key] of [[field('textarea'),'a'],[field('input:not'),'o'],[field('[contenteditable]'),'d']]){
    const event=press(key,{target});assert.equal(keys.handle(event),false);assert.equal(event.prevented,false);
  }
  const ctrl=press('k',{ctrlKey:true,target:field('textarea')});assert.equal(keys.handle(ctrl),true,'modified chords still work in fields');
  const button=press('a',{target:{closest:()=>null}});assert.equal(keys.handle(button),true);assert.equal(button.prevented,true);
  assert.deepEqual(queued.map(item=>item.chord),['Ctrl+K','A']);
});
test('Enter in a composer is intercepted even before Rust declares the composer scope',()=>{
  const {keys,queued}=fixture();
  const target=attrs=>({getAttribute:name=>attrs[name]??null,matches:sel=>sel==='textarea'&&attrs.tag==='textarea',closest:()=>null});
  const composer=press('Enter',{target:target({'data-focus':'Composer(Main)',tag:'textarea'})});
  assert.equal(keys.handle(composer),true);assert.equal(composer.prevented,true);assert.equal(queued.at(-1).chord,'Enter');
  assert.equal(keys.handle(press('Enter',{target:target({'data-focus':'FolderPath',tag:'textarea'})})),false);
  assert.equal(keys.handle(press('Enter',{shiftKey:true,target:target({'data-focus':'Composer(Main)',tag:'textarea'})})),false);
});
