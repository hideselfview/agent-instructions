// The SharedWorker that every scratch view of a project in the browser shares
// (scratch_view.rs). A browser allows six connections to a host over HTTP/1.1,
// so the views cannot each hold an events stream: this worker holds the one,
// for the worktrees its views draw from, and tells each view when its
// worktree changed.
//
// A view sends {join: <worktree>, events: <address>} when it opens and {leave: true} when it
// goes. The worker sends each view {type: "changed"} when its worktree
// changed or the stream started following it, {type: "refused", error} when
// the stream can't follow it, and {type: "lost", closed} when the stream
// broke (closed: the browser gave up on it).
let events = null; // the address the page gives, with {worktrees} in it
const views = new Map(); // port -> worktree
let opened = new Set(); // the worktrees the current stream was opened for
let following = new Set(); // the worktrees the current stream follows
let refused = new Map(); // the worktrees the current stream can't follow, with why
let stream = null;

function tell(worktree, message) {
  for (const [port, name] of views) if (name === worktree) port.postMessage(message);
}

// Opens the stream for every worktree that a view draws from or the last
// stream was opened for. A view that joins a worktree the stream follows
// is told at once; every other view draws again when the new stream follows.
function open() {
  if (stream) stream.close();
  for (const name of views.values()) opened.add(name);
  following = new Set();
  refused = new Map();
  stream = new EventSource(events.replace("{worktrees}", [...opened].map(encodeURIComponent).join("/")));
  stream.addEventListener("following", e => {
    following = new Set(JSON.parse(e.data));
    for (const name of following) tell(name, {type: "changed"});
  });
  stream.addEventListener("refused", e => {
    const {worktree, error} = JSON.parse(e.data);
    refused.set(worktree, error);
    tell(worktree, {type: "refused", error});
  });
  stream.addEventListener("changed", e => tell(JSON.parse(e.data).worktree, {type: "changed"}));
  stream.addEventListener("error", () => {
    for (const port of views.keys()) port.postMessage({type: "lost", closed: stream.readyState === EventSource.CLOSED});
  });
}

onconnect = e => {
  const port = e.ports[0];
  port.onmessage = m => {
    if (m.data.leave) {
      views.delete(port);
      return;
    }
    const name = m.data.join;
    events = m.data.events;
    views.set(port, name);
    if (!opened.has(name)) open();
    else if (following.has(name)) port.postMessage({type: "changed"});
    else if (refused.has(name)) port.postMessage({type: "refused", error: refused.get(name)});
  };
};
