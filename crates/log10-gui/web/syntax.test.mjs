// Every served module must parse: a duplicate import once left the whole page blank with no test failing.
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {readdirSync} from 'node:fs';
import {fileURLToPath} from 'node:url';

const dir=fileURLToPath(new URL('.',import.meta.url));
for(const name of readdirSync(dir).filter(name=>name.endsWith('.mjs'))){
  test(`${name} parses`,()=>{
    const result=spawnSync(process.execPath,['--check',dir+name],{encoding:'utf8'});
    assert.equal(result.status,0,result.stderr);
  });
}
