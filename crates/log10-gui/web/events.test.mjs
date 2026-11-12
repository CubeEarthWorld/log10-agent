import assert from 'node:assert/strict';
import {test} from 'node:test';
import {EventQueue,FIFO_EVENTS,binaryChild,changeValue,elementId,idTarget} from './events.mjs';
import {Fields} from './fields.mjs';
const node=(id,extra={})=>({tagName:'BUTTON',disabled:false,getAttribute:name=>name==='data-dioxus-id'?id:null,closest(){return this;},...extra});
function page(){
  const attached=new Set(),sent=[],fields=new Fields(message=>sent.push(message));
  const root={contains:target=>target===root||attached.has(target),getAttribute:()=> '0'};
  const queue=new EventQueue(message=>sent.push(message),root,()=>fields.values(root),values=>fields.ready(root,values));
  const add=(id,extra)=>{const el=node(String(id),extra);attached.add(el);return el;};
  return {attached,sent,fields,root,queue,add};
}
// Rust's Link (bridge/mod.rs): ACK anchoring, `Ready(sequence)` for loose batches, batch > consumed.
function rust(){
  const link={state:'cold',sequence:0,consumed:0,delivered:[],dropped:0,frames:0};
  const accept=(batch,fields=[],events=[])=>{
    if(batch<=link.consumed){link.dropped++;return;}
    link.consumed=batch;for(const field of fields)link.delivered.push(field);for(const event of events)link.delivered.push(event);
  };
  link.receive=message=>{
    if(message.kind==='ready')link.state='ready';
    else if(message.kind==='ack'&&link.state==='flight'&&link.sequence===message.sequence){link.state='ready';if(message.batch!==undefined)accept(message.batch,message.fields,message.events);}
    else if(message.kind==='events'&&link.state==='ready'&&link.sequence===message.sequence)accept(message.batch,message.fields,message.events);
  };
  link.frame=()=>{if(link.state!=='ready')return null;link.state='flight';link.frames++;return {sequence:++link.sequence,consumed:link.consumed};};
  return link;
}
const apply=(queue,frame)=>{queue.consume(frame.consumed);queue.ack(frame.sequence);};
function wired(){const p=page(),link=rust();p.queue.send=message=>{p.sent.push(message);link.receive(message);};p.fields.send=p.queue.send;link.receive({kind:'ready'});return {...p,link};}

test('omitted_field_blocks_submit',()=>{
  const {queue,fields,sent,add,root}=page();
  const a=add(1,{'data-field':'draft:a'}),b=add(2,{'data-field':'command-chat'});
  // The fixture's getAttribute reads properties through the override below.
  for(const [el,id] of [[a,'draft:a'],[b,'command-chat']]){const get=el.getAttribute.bind(el);el.value='x'.repeat(90000);el.getAttribute=name=>name==='data-field'?id:get(name);fields.input(el,1);}
  const send=add(3);const get=send.getAttribute.bind(send);send.getAttribute=name=>name==='data-input-dependency'?'command-chat':get(name);
  queue.click(send);queue.ack(2);
  let batch=sent.at(-1);assert.equal(batch.kind,'ack');assert.equal(batch.fields.length,1);assert.equal(batch.events.length,0);
  fields.dirty.delete(a);queue.consume(batch.batch);queue.ack(3);
  batch=sent.at(-1);assert.equal(batch.fields[0].field,'command-chat');assert.equal(batch.fields[0].value,b.value);assert.equal(batch.events[0].el,3);
  fields.composing=b;queue.consume(batch.batch);queue.click(send);queue.ack(4);
  assert.equal((sent.at(-1).events||[]).some(event=>event.el===3),false);
  const stop=add(4);const stopGet=stop.getAttribute.bind(stop);stop.getAttribute=name=>name==='data-focus'?'Stop(log:a)':stopGet(name);queue.click(stop);queue.ack(5);assert.equal(sent.at(-1).events.some(event=>event.el===4),true);
  assert.equal(fields.ready(root,fields.values(root)),false);
});

test('all_submit_controls_wait_for_fields',()=>{
  for(const [control,field] of [['Send(log:a)','draft:log:a'],['SessionNameSave','session-name'],['FolderOpen','folder-path'],['CommandChatSend','command-chat'],['CommandSteerSend(7)','command-steer:log:a/7'],['CommandStart','command-chat'],['PaletteRun','palette'],['TodoAdd','todo-input'],['TodoNewList','todo-input']]){
    const {queue,fields,sent,add}=page();
    const input=add(1,{value:control==='PaletteRun'?'/new':'latest'}),get=input.getAttribute;
    input.getAttribute=name=>name==='data-field'?field:get(name);fields.input(input,1);fields.composing=input;
    const button=add(2),getButton=button.getAttribute;
    button.getAttribute=name=>name==='data-input-dependency'?field:getButton(name);
    queue.click(button);queue.ack(2);
    assert.equal((sent.at(-1).events||[]).length,0,control);
    assert.equal(sent.at(-1).kind,'ack','composition never holds the render ACK');
    fields.composing=null;
    const deliver=queue.fields;queue.fields=()=>[];queue.ack(3);
    assert.equal((sent.at(-1).events||[]).length,0,`${control}: an omitted edit still blocks submission`);
    queue.fields=deliver;queue.ack(4);
    assert.equal(sent.at(-1).fields[0].value,input.value,control);
    assert.equal(sent.at(-1).events[0].el,2,control);
  }
});

test('the FIFO holds 32 entries and the 33rd is rejected with queue, never silently dropped',()=>{
  const {queue,sent,add}=page();queue.sequence=1;
  for(let at=0;at<FIFO_EVENTS;at++)assert.equal(queue.push('click',add(at)),true);
  assert.equal(queue.entries.length,FIFO_EVENTS);
  assert.equal(queue.push('click',add(99)),false);
  assert.deepEqual(sent.at(-1),{kind:'input_rejected',reason:'queue'});assert.equal(queue.entries.length,FIFO_EVENTS);
  assert.equal(sent.filter(message=>message.kind==='events').length,1,'only one batch awaits consumption');
  assert.equal(sent.find(message=>message.kind==='events').events.length,1);
});
test('Stop clicked while frames stream every 16 ms is delivered 100/100 exactly once and in order',()=>{
  const {queue,link,add}=wired();
  apply(queue,link.frame());
  const stops=[];
  for(let round=0;round<100;round++){
    const stop=add(round);stops.push(round);
    // Every third click lands while a frame is in flight (Rust ignores the loose batch); the others arrive idle.
    const frame=link.frame();
    if(round%3===0){queue.click(stop);if(frame)apply(queue,frame);}
    else{if(frame)apply(queue,frame);queue.click(stop);}
  }
  for(let drain=0;drain<4;drain++){const frame=link.frame();if(frame)apply(queue,frame);}
  assert.deepEqual(link.delivered.map(event=>event.el),stops);
  assert.equal(new Set(link.delivered.map(event=>event.el)).size,100);
});
test('input then click in one batch sends the visible text first (fields before events)',()=>{
  const {queue,fields,sent,add,attached,root}=page();
  const draft={getAttribute:name=>name==='data-field'?'draft:3f1a':null,value:'hello',selectionStart:5,selectionEnd:5};
  attached.add(draft);queue.sequence=4;fields.input(draft,4);
  queue.click(add(7));
  const batch=sent.find(message=>message.kind==='events');
  assert.deepEqual(batch,{kind:'events',sequence:4,batch:1,fields:[{field:'draft:3f1a',value:'hello',edit:1}],events:[{t:'click',el:7}]});
  assert.equal(sent.findIndex(message=>message.kind==='field')<sent.indexOf(batch),true,'typing is announced first');
  const link=rust();link.receive({kind:'ready'});link.state='ready';link.sequence=4;link.receive(batch);
  assert.deepEqual(link.delivered,[{field:'draft:3f1a',value:'hello',edit:1},{t:'click',el:7}]);
  assert.equal(root.contains(draft),true);
});
test('batch fields obey the 4-field and byte limits and skip composing fields',()=>{
  const {fields,root,attached}=page();
  const make=(id,value)=>{const el={getAttribute:()=>id,value,selectionStart:0,selectionEnd:0};attached.add(el);fields.dirty.set(el,{seq:0,tries:0});return el;};
  const els=['a','b','c','d','e'].map(id=>make(id,'x'));
  assert.deepEqual(fields.values(root).map(field=>field.field),['a','b','c','d']);
  fields.dirty.clear();const big=make('big','界'.repeat(30000)),second=make('second','界'.repeat(20000)),small=make('small','ab');
  assert.deepEqual(fields.values(root).map(field=>field.field),['big','small']);
  fields.composing=big;assert.deepEqual(fields.values(root).map(field=>field.field),['second','small']);assert.equal(els.length,5);
});
test('a node that left the DOM is counted once as stale and never sent',()=>{
  const {queue,sent,add,attached}=page();queue.sequence=2;
  const gone=add(1),keep=add(2);queue.entries.push({t:'click',node:gone,payload:{},batch:0},{t:'click',node:keep,payload:{},batch:0});
  attached.delete(gone);queue.flush();
  assert.deepEqual(sent,[{kind:'events',sequence:2,batch:1,events:[{t:'click',el:2}]},{kind:'stale_events',count:1}]);
  queue.consume(1);queue.ack(3);assert.deepEqual(sent.slice(2),[{kind:'ack',sequence:3}],'reported once');
  const nan=add(0,{getAttribute:()=> 'x'});queue.push('click',nan);
  assert.deepEqual(sent.at(-1),{kind:'stale_events',count:1},'no numeric data-dioxus-id');
});
test('a batch that Rust did not consume is resent in the next ACK with a higher batch number',()=>{
  const {queue,link,add}=wired();
  apply(queue,link.frame());
  const frame=link.frame();// Rust is now in flight: the loose batch is ignored
  const el=add(5);queue.click(el);queue.click(add(6));
  assert.equal(link.delivered.length,0);assert.equal(queue.entries.every(entry=>entry.batch===1||entry.batch===0),true);
  apply(queue,frame);
  assert.deepEqual(link.delivered.map(event=>event.el),[5,6]);assert.equal(link.consumed,2);
  apply(queue,link.frame());assert.equal(queue.entries.length,0,'consumed batches are dropped');assert.equal(link.delivered.length,2);
});
test('events queued while a batch is awaiting consumption wait for the next frame',()=>{
  const {queue,link,sent,add}=wired();apply(queue,link.frame());
  queue.click(add(1));queue.click(add(2));
  assert.equal(sent.filter(message=>message.kind==='events').length,1);
  apply(queue,link.frame());
  assert.deepEqual(sent.at(-1),{kind:'ack',sequence:2,batch:2,events:[{t:'click',el:2}]});
  assert.deepEqual(link.delivered.map(event=>event.el),[1,2]);
});
test('click, change and focus targets resolve to the nearest enabled Rust element, never the root',()=>{
  const {queue,sent,add,root}=page();queue.sequence=1;
  queue.click({});queue.click(null);queue.click(root);queue.click(add(3,{disabled:true}));
  assert.equal(sent.length,0);
  const select=add(4,{tagName:'SELECT',value:'dark'});queue.change(select);
  const box=add(5,{tagName:'INPUT',type:'checkbox',checked:true,value:'on'});queue.change(box);
  const text=add(6,{tagName:'INPUT',type:'text',value:'x'});queue.change(text);
  assert.equal(changeValue(box),'true');assert.equal(changeValue(text),null);
  assert.equal(idTarget(root,{closest:()=>root}),null);
  assert.deepEqual(sent[0].events,[{t:'change',el:4,value:'dark'}]);
  queue.consume(1);queue.change(add(7,{tagName:'SELECT',value:'x'.repeat(1025)}));
  assert.deepEqual(sent.at(-1),{kind:'input_rejected',reason:'limit'});
  assert.equal(elementId(root,select),4);assert.equal(elementId(root,add(8,{getAttribute:()=> '4294967296'})),null);
  queue.focus(add(9));assert.equal(queue.has('focus'),true);
});
test('key and pointer entries need no node; unsent pointer moves are coalesced inside the FIFO',()=>{
  const {queue,sent}=page();
  queue.push('key',null,{chord:'Escape'});
  queue.push('pointer',null,{phase:'move',handle:'pane:1',x:1,y:1});
  queue.push('pointer',null,{phase:'move',handle:'pane:1',x:2,y:2});
  queue.sequence=1;queue.ack(1);
  assert.deepEqual(sent.at(-1),{kind:'ack',sequence:1,batch:1,events:[{t:'key',chord:'Escape'},{t:'pointer',phase:'move',handle:'pane:1',x:2,y:2}]});
});
test('binary paths include static text, dynamic text and placeholders and reject absent/deep paths',()=>{
  const text={kind:'static',childNodes:[]},dynamic={kind:'dynamic',childNodes:[]},placeholder={kind:'comment',childNodes:[]};
  const root={childNodes:[text,{childNodes:[dynamic,placeholder]}]};
  assert.equal(binaryChild(root,new Uint8Array()),root);assert.equal(binaryChild(root,new Uint8Array([0])),text);
  assert.equal(binaryChild(root,new Uint8Array([1,0])),dynamic);assert.equal(binaryChild(root,new Uint8Array([1,1])),placeholder);
  assert.throws(()=>binaryChild(root,new Uint8Array([2])));assert.throws(()=>binaryChild({childNodes:[]},new Uint8Array([0])));
  assert.throws(()=>binaryChild(undefined,new Uint8Array()));assert.throws(()=>binaryChild(root,new Uint8Array(17)));assert.throws(()=>binaryChild(root,[1,0]));
});
test('queued clicks and keys keep the displayed nonce across resend and a new card',()=>{
  const {queue,sent,root,add}=page();let nonce='a'.repeat(32);
  root.querySelector=()=>({getAttribute:()=>nonce});
  queue.click(add(3));queue.push('key',null,{chord:'A'});
  nonce='b'.repeat(32);queue.ack(1);
  assert.deepEqual(sent.at(-1).events.map(e=>e.nonce),['a'.repeat(32),'a'.repeat(32)]);
  queue.ack(2);assert.deepEqual(sent.at(-1).events.map(e=>e.nonce),['a'.repeat(32),'a'.repeat(32)]);
  queue.consume(queue.batch);queue.click(add(4));
  assert.equal(sent.at(-1).events[0].nonce,'b'.repeat(32));
});

const keyInput=(add,form,value,extra={})=>{
  const input=add(7,{value,type:'text',disabled:false,...extra});const get=input.getAttribute.bind(input);
  input.getAttribute=name=>name==='data-secret'?String(form):get(name);return input;
};
test('the key field is read once, emptied and hidden at once, and rides the FIFO as one secret entry until Rust consumes it',()=>{
  const {queue,sent,add}=page();const input=keyInput(add,5,'nonsecret fixture');
  assert.equal(queue.secret(input,{disabled:false}),true);
  assert.equal(input.value,'');assert.equal(input.type,'password');
  queue.ack(1);
  const batch=sent.at(-1);assert.deepEqual(batch.events.map(event=>[event.t,event.el,event.form,event.value]),[['secret',7,5,'nonsecret fixture']]);
  queue.consume(batch.batch);assert.equal(queue.entries.length,0,'nothing keeps the value after the ACK');
  queue.ack(2);assert.equal(sent.at(-1).events,undefined,'a consumed secret is never sent again');
});
test('an empty, over-limit, disabled or unnumbered key is not sent, and a refused one is not emptied',()=>{
  const {queue,sent,add}=page();queue.ack(1);
  assert.equal(queue.secret(keyInput(add,5,''),null),false);
  const long=keyInput(add,5,'x'.repeat(4097));assert.equal(queue.secret(long,null),false);assert.equal(long.value.length,4097,'the person keeps what was typed');
  assert.deepEqual(sent.at(-1),{kind:'input_rejected',reason:'limit'});
  assert.equal(queue.secret(keyInput(add,5,'nonsecret fixture',{disabled:true}),null),false);
  const held=keyInput(add,5,'nonsecret fixture');assert.equal(queue.secret(held,{disabled:true}),false);assert.equal(held.value,'nonsecret fixture');
  assert.equal(queue.secret(keyInput(add,'x','nonsecret fixture'),null),false);
  assert.equal(queue.entries.length,0);
});
test('a key waits behind a field still being typed, and a form that left the page drops it as stale',()=>{
  const {queue,fields,sent,add,attached}=page();queue.ack(1);
  const field=add(9,{'data-field':'custom-url',value:'http://127.0.0.1'});const get=field.getAttribute.bind(field);field.getAttribute=name=>name==='data-field'?'custom-url':get(name);
  fields.dirty.set(field,{seq:-1,tries:0});fields.composing=field;
  const input=keyInput(add,3,'nonsecret fixture');assert.equal(queue.secret(input,null),true);
  queue.flush();assert.equal(sent.filter(message=>message.kind==='events').length,0,'the secret waits for the typed address');
  fields.composing=null;fields.dirty.delete(field);attached.delete(input);queue.ack(2);
  const ack=sent.findLast(message=>message.kind==='ack');assert.equal(ack.events,undefined);assert.equal(sent.filter(message=>message.kind==='stale_events').length,1,'a closed form is stale: its secret is dropped');
  assert.equal(queue.entries.length,0);queue.secret(keyInput(add,3,'nonsecret fixture'),null);queue.close();assert.equal(queue.entries.length,0,'closing the page empties the FIFO');
});
