// Test the real download and extraction on loopback, including SHA-256 rejection.
const http = require('node:http');
const fs = require('node:fs');
const path = require('node:path');
const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const { createHash } = require('node:crypto');
const [compiler, version, zipPath, work, size, tag] = process.argv.slice(2);
const archive = fs.readFileSync(zipPath);
const sha = createHash('sha256').update(archive).digest('hex');
let invalid = false;
let requests = 0;
const server = http.createServer((request, response) => {
  if (request.url !== '/Belyash-MP-win-x64.zip') {
    response.writeHead(404).end();
    return;
  }
  requests++;
  response.setHeader('Content-Type', 'application/zip');
  response.setHeader('Content-Length', archive.length + Number(invalid));
  response.write(archive);
  response.end(invalid ? '!' : '');
});
function run(file, args) {
  return new Promise((resolve, reject) => {
    const child = spawn(file, args, {windowsHide: true, stdio: 'inherit', timeout: 90000});
    child.once('error', reject);
    child.once('exit', (code, signal) => signal ? reject(Error(signal)) : resolve(code));
  });
}
server.listen(0, '127.0.0.1', async () => {
  try {
    const single = path.join(work, 'single');
    fs.mkdirSync(single);
    assert.equal(await run(compiler, ['/Q', '/DSmokeTest', '/DPlayerVersion=' + version,
      '/DPlayerTag=' + tag, '/DBundleDir=' + path.join(work, 'bundle'), '/DOutput=' + single,
      path.resolve('installer/Belyash-MP.iss')]), 0);
    assert.deepEqual(fs.readdirSync(single), ['Belyash-MP-Setup.exe']);
    assert.equal(await run(path.join(single, 'Belyash-MP-Setup.exe'), [
      '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-', '/DIR=' + path.join(work, 'standalone'),
      '/LOG=' + path.join(work, 'standalone.log')]), 0);
    assert.equal(requests, 0);
    console.log('standalone: installed from one EXE');
    assert.equal(await run(compiler, ['/Q', '/DSmokeTest', '/DTestPort=' + server.address().port,
      '/DPlayerVersion=' + version, '/DPlayerTag=' + tag, '/DUnpackedSize=' + size, '/DPayloadHash=' + sha,
      '/DOutput=' + work, path.resolve('installer/Belyash-MP.iss')]), 0);
    for (const name of ['valid', 'altered', 'local', 'local-altered']) {
      invalid = name.endsWith('altered');
      const local = name.startsWith('local');
      if (local) {
        const beside = path.join(work, path.basename(zipPath));
        fs.writeFileSync(beside, invalid ? Buffer.concat([archive, Buffer.from('!')]) : archive);
      }
      const prior = requests;
      const dir = path.join(work, name);
      const code = await run(path.join(work, 'Belyash-MP-Setup.exe'), [
        '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-', '/DIR=' + dir,
        '/LOG=' + path.join(work, name + '.log')]);
      if (local) assert.equal(requests, prior, 'Private installation contacted the server');
      else assert.ok(requests > prior, 'The installer did not request the archive');
      assert.equal(code === 0, !invalid, 'Unexpected setup exit code: ' + code);
      assert.equal(fs.existsSync(path.join(dir, 'Belyash MP.exe')), !invalid);
      console.log(name + ' package: ' + (invalid ? 'rejected' : 'installed'));
    }
  } catch (error) {
    console.error(error);
    process.exitCode = 1;
  } finally { server.close(); }
});
