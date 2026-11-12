import test from 'node:test';
import assert from 'node:assert/strict';
import {reviewedThrough,inspectDocuments,advanceReview} from './viewer.mjs';
test('full review requires a continuous visible scroll, including the last viewport',()=>{
  assert.equal(reviewedThrough(0,800,200,1000),0);
  assert.equal(reviewedThrough(0,0,200,1000),200);
  assert.equal(reviewedThrough(200,180,200,1000),380);
  assert.equal(reviewedThrough(380,800,200,1000),380);
  assert.equal(reviewedThrough(800,800,300,1000),1000);
  assert.equal(reviewedThrough(0,0,600,300),300);
});
test('a reused document cannot carry review progress to another nonce or count clipped text',()=>{
  globalThis.innerHeight=1000;
  let nonce='first',sent=0;
  const doc={scrollTop:0,clientHeight:200,scrollHeight:1000,getBoundingClientRect:()=>({top:0,bottom:200,height:200})};
  const end={closest:selector=>selector==='.viewer-document'?doc:null,hasAttribute:()=>true,getAttribute:()=>nonce,getBoundingClientRect:()=>({top:999-doc.scrollTop,bottom:1000-doc.scrollTop}),matches:()=>true,disabled:false};
  const root={querySelectorAll:selector=>selector==='[data-result-failed=true]'?[]:[end]},progress=new WeakMap();
  for(const position of [0,200,400,600,800]){doc.scrollTop=position;inspectDocuments(root,()=>sent++,progress);}
  assert.equal(sent,1);
  nonce='second';inspectDocuments(root,()=>sent++,progress);assert.equal(sent,1,'the new request starts from zero');
  doc.scrollTop=0;doc.parentElement={parentElement:root,matches:()=>true,getBoundingClientRect:()=>({top:100,bottom:200})};
  inspectDocuments(root,()=>sent++,progress);assert.equal(progress.get(doc).through,0,'an ancestor clipped the beginning');
});
test('a failed result reveals the failing line once per entry without marking approval reviewed',()=>{
  let entry='1',hidden=false;
  const doc={scrollTop:0,clientHeight:300,closest:()=>hidden?{}:null,getAttribute:()=>entry,querySelector:()=>({getBoundingClientRect:()=>({top:600})}),getBoundingClientRect:()=>({top:100})};
  const root={querySelectorAll:selector=>selector==='[data-result-failed=true]'?[doc]:[]};
  const noReview=()=>assert.fail('opening a result must not certify an approval');
  inspectDocuments(root,noReview);assert.equal(doc.scrollTop,400);
  doc.scrollTop=30;inspectDocuments(root,noReview);assert.equal(doc.scrollTop,30);
  entry='2';hidden=true;inspectDocuments(root,noReview);assert.equal(doc.scrollTop,30);
  hidden=false;inspectDocuments(root,noReview);assert.equal(doc.scrollTop,430);
});

test('closed approval details cannot certify the document',()=>{
  let sent=0;
  const doc={};
  const end={closest:selector=>selector==='.viewer-document'?doc:{}};
  const root={querySelectorAll:selector=>selector==='[data-result-failed=true]'?[]:[end]};
  inspectDocuments(root,()=>sent++);assert.equal(sent,0);
});

test('a fixed history control cannot hide the beginning of a certified review',()=>{
  globalThis.innerHeight=1000;let covered=true,sent=0;
  const history={querySelectorAll:()=>[{getBoundingClientRect:()=>covered?{top:0,bottom:40,height:40}:{top:0,bottom:0,height:0}}]};
  const doc={scrollTop:0,scrollHeight:200,getBoundingClientRect:()=>({top:0,bottom:200,height:200}),closest:s=>s==='.history'?history:null};
  const end={closest:s=>s==='.viewer-document'?doc:null,hasAttribute:()=>true,getAttribute:()=> 'bound',getBoundingClientRect:()=>({top:199,bottom:200}),matches:()=>true,disabled:false};
  const root={querySelectorAll:s=>s==='[data-result-failed=true]'?[]:[end]},progress=new WeakMap();
  inspectDocuments(root,()=>sent++,progress);assert.equal(sent,0);assert.equal(progress.get(doc).through,0);
  covered=false;inspectDocuments(root,()=>sent++,progress);assert.equal(sent,1);
});

test('reflow during review requires a new continuous pass from the beginning',()=>{
  globalThis.innerHeight=1000;let width=200,sent=0;
  const doc={scrollTop:0,scrollHeight:200,getBoundingClientRect:()=>({top:0,bottom:100,height:100,width})};
  const end={closest:s=>s==='.viewer-document'?doc:null,hasAttribute:()=>true,getAttribute:()=> 'bound',getBoundingClientRect:()=>({top:199-doc.scrollTop,bottom:200-doc.scrollTop}),matches:()=>true,disabled:false};
  const root={querySelectorAll:s=>s==='[data-result-failed=true]'?[]:[end]},progress=new WeakMap();
  inspectDocuments(root,()=>sent++,progress);assert.equal(progress.get(doc).through,100);
  width=400;doc.scrollTop=100;inspectDocuments(root,()=>sent++,progress);assert.equal(sent,0);assert.equal(progress.get(doc).through,0);
  doc.scrollTop=0;inspectDocuments(root,()=>sent++,progress);doc.scrollTop=100;inspectDocuments(root,()=>sent++,progress);assert.equal(sent,1);
});

test('primary review opens then advances overlapping viewports without acknowledging',()=>{
  let inspected=0,moved=0;const details={open:false},doc={scrollTop:900,clientHeight:100,scrollIntoView(){moved++;}};
  const card={querySelector:s=>s==='.approval-evidence'?details:doc};const button={closest:()=>card};const target={closest:()=>button};
  assert.equal(advanceReview(target,()=>inspected++),true);assert.equal(details.open,true);assert.equal(doc.scrollTop,0);assert.equal(inspected,0);
  advanceReview(target,()=>inspected++);assert.equal(inspected,1);assert.equal(doc.scrollTop,80);assert.equal(moved,2);
  assert.equal(advanceReview(null,()=>assert.fail()),false);
});
