// Run the embedded browser code with real multipart fetch and a local HTTP peer.
// node --test foxy-services/tests/foxydrop-page.mjs  (Node 22+)
import { test } from 'node:test';
import { strict as assert } from 'node:assert';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { once } from 'node:events';
import { runInNewContext } from 'node:vm';

const source = readFileSync(new URL('../src/foxydrop/page.rs', import.meta.url), 'utf8');
const script = source.split('<script>')[1].split('</script>')[0].replaceAll('{{run}}', 'current');

async function browser(t) {
    const received = [];
    let active = 0, peak = 0;
    const server = createServer(async (req, res) => {
        peak = Math.max(peak, ++active);
        const data = await new Response(req, {headers:req.headers}).formData();
        const file = data.get('file');
        received.push([req.url, file.name, await file.text(), data.getAll('file').length]);
        await new Promise(resolve => setTimeout(resolve, 5));
        active--;
        if (file.name === 'stop.plt') { res.destroy(); return; }
        res.writeHead(file.name.endsWith('.txt') ? 415 : 200, {'Content-Type':'application/json'});
        res.end(JSON.stringify({message: 'reply'}));
    });
    server.listen(0, '127.0.0.1');
    await once(server, 'listening');
    t.after(() => server.close());
    const base = 'http://127.0.0.1:' + server.address().port;
    const elements = {};
    const document = {getElementById: id => elements[id] ??= {textContent:'', checked:false}};
    runInNewContext(script, {document, FormData, fetch: (url, opts) => fetch(base+url,opts)});
    return {elements, received, peak:()=>peak, choose(...names) {
        elements.file.files = names.map((name,i) => new File([String(i)],name));
        return elements.file.onchange();
    }};
}

test('multiple selection, normal rejection, duplicate names, no overlap', async t => {
    assert.match(source, /type="file"[^>]+multiple/);
    const {elements, received, peak, choose} = await browser(t);
    await choose();
    const run = choose('a.gpx','bad.txt','a.gpx');
    assert.equal(elements.pick.disabled,true);
    await run;
    assert.equal(peak(),1);
    assert.deepEqual(received, [['/upload/current','a.gpx','0',1],
        ['/upload/current','bad.txt','1',1],['/upload/current','a.gpx','2',1]]);
    assert.match(elements.status.textContent,/2 \/ 3/);
    assert.equal(elements.file.value,'');
    assert.equal(elements.pick.disabled,false);
});

test('one file per picker invocation, clear and explicit send', async t => {
    const {elements, received, choose} = await browser(t);
    elements.batch.checked=true;
    elements.batch.onchange();
    await choose('discard.wpt');
    elements.clear.onclick();
    await choose('a.wpt');
    await choose('b.plt');
    assert.equal(received.length,0);
    await elements.send.onclick();
    assert.deepEqual(received.map(x=>x[1]),['a.wpt','b.plt']);
    assert.match(elements.status.textContent,/2 \/ 2/);
});

test('disconnect stops remaining requests and leaves the picker usable', async t => {
    const {elements, received, choose} = await browser(t);
    await choose('ok.gpx','stop.plt','later.wpt');
    assert.equal(received.length,2);
    assert.match(elements.report.textContent,/later.wpt/);
    assert.match(elements.status.textContent,/1 \/ 3/);
    assert.equal(elements.pick.disabled,false);
    await choose('later.wpt');
    assert.equal(received.length,3);
});
