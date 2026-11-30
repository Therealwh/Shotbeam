// Drive the real Shotbeam Updates panel in its owned WebView2 instance.
import assert from 'node:assert/strict';

const [port, action, version, title, notes] = process.argv.slice(2);
const deadline = Date.now() + 40_000;
const delay = ms => new Promise(resolve => setTimeout(resolve, ms));

async function waitFor(check, description) {
  let lastError;
  while (Date.now() < deadline) {
    try {
      const value = await check();
      if (value) return value;
    } catch (error) {
      lastError = error;
    }
    await delay(150);
  }
  throw new Error(`Timed out waiting for ${description}`, { cause: lastError });
}

const page = await waitFor(async () => {
  const response = await fetch(`http://127.0.0.1:${port}/json/list`, {
    signal: AbortSignal.timeout(1500),
  });
  const targets = await response.json();
  return targets.find(target => target.type === 'page' && target.title === title &&
    ['http://tauri.localhost', 'https://tauri.localhost'].includes(new URL(target.url).origin));
}, 'fixture WebView2 page in the runner desktop session');

const endpoint = new URL(page.webSocketDebuggerUrl);
assert.equal(endpoint.protocol, 'ws:');
assert.equal(endpoint.host, `127.0.0.1:${port}`);
const socket = new WebSocket(endpoint);
let messageId = 0;

function evaluate(expression) {
  return new Promise((resolve, reject) => {
    const id = ++messageId;
    const timer = setTimeout(() => {
      socket.removeEventListener('message', receive);
      reject(new Error('WebView2 evaluation timed out'));
    }, 4_000);
    function receive(event) {
      const reply = JSON.parse(event.data);
      if (reply.id !== id) return;
      clearTimeout(timer);
      socket.removeEventListener('message', receive);
      const error = reply.error ?? reply.result?.exceptionDetails;
      if (error) reject(new Error(JSON.stringify(error)));
      else resolve(reply.result.result.value);
    }
    socket.addEventListener('message', receive);
    socket.send(JSON.stringify({
      id,
      method: 'Runtime.evaluate',
      params: { expression, returnByValue: true },
    }));
  });
}

const panel = "document.getElementById('settings-panel-updates')";
const panelContains = text => evaluate(`${panel}?.innerText.includes(${JSON.stringify(text)})`);
const click = label => evaluate(`(() => {
  const button = [...${panel}.querySelectorAll('button')].find(
    item => item.textContent.trim() === ${JSON.stringify(label)},
  );
  if (!button || button.disabled) return false;
  button.click();
  return true;
})()`);

try {
  await new Promise((resolve, reject) => {
    socket.addEventListener('open', resolve, { once: true });
    socket.addEventListener('error', () => reject(new Error('WebView2 debugger connection failed')), { once: true });
  });
  await waitFor(() => evaluate(`(() => {
    let tab = document.getElementById('settings-tab-updates');
    if (!tab) document.querySelector('.app-bar > button')?.click();
    tab = document.getElementById('settings-tab-updates');
    if (!tab) return false;
    tab.click();
    return true;
  })()`), 'Settings → Updates');
  await waitFor(() => panelContains(`Installed version · ${version}`), `installed version ${version}`);
  assert(await panelContains('This build uses a single update channel set at build time.'));

  if (action === 'install') {
    await evaluate(`localStorage.setItem('sb801.profile', ${JSON.stringify(title)})`);
    await waitFor(() => click('Check for updates'), 'Check for updates button');
    await waitFor(() => panelContains('Update available · 0.1.1'), 'the 0.1.1 update offer');
    assert(await panelContains(notes));
    await waitFor(() => click('Install and restart'), 'Install and restart button');
    console.log('Updates panel showed 0.1.0 and the 0.1.1 offer with notes. Install and restart selected.');
  } else if (action === 'relaunch') {
    assert.equal(await evaluate("localStorage.getItem('sb801.profile')"), title);
    await waitFor(() => click('Check for updates'), 'Check for updates after relaunch');
    await waitFor(() => panelContains('Shotbeam is up to date.'), 'the up-to-date result');
    console.log('Relaunched Updates panel showed 0.1.1, kept the same profile, and reported up to date.');
  } else {
    throw new Error(`Invalid smoke action: ${action}`);
  }
} catch (error) {
  if (socket.readyState === WebSocket.OPEN) {
    try { console.error('Updates panel:', await evaluate(`${panel}?.innerText`)); } catch {}
  }
  throw error;
} finally {
  socket.close();
}
