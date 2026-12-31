const { invoke } = window.__TAURI__.core;
const { emitTo, listen } = window.__TAURI__.event;
const box = document.getElementById("camera");
const video = document.getElementById("video");

/** Camera whose picture is shown or asked for; undefined is none. */
let device;
let stream = null;

function stop() {
  stream?.getTracks().forEach((track) => track.stop());
  stream = video.srcObject = null;
}

async function open(wanted) {
  stop();
  device = wanted;
  try {
    const opened = await navigator.mediaDevices.getUserMedia({
      video: { deviceId: wanted ? { exact: wanted } : undefined, width: { ideal: 1920 }, height: { ideal: 1080 }, frameRate: { ideal: 30 } },
    });
    // The user may have turned it off or chosen another one meanwhile.
    if (device !== wanted) return opened.getTracks().forEach((track) => track.stop());
    stream = opened;
    video.srcObject = opened;
    opened.getVideoTracks()[0].onended = () => fail("the camera was disconnected");
  } catch (error) {
    if (device === wanted) fail(`${error.name}: ${error.message}`);
  }
}

function fail(reason) {
  stop();
  device = undefined;
  emitTo("main", "camera-failed", reason);
}

async function show() {
  await invoke("camera_ready", { width: video.videoWidth, height: video.videoHeight });
  emitTo("main", "camera-shown");
}
video.onloadeddata = show;
// Phones send another shape after they are turned.
video.onresize = () => video.readyState >= 2 && show();

await listen("camera", async ({ payload }) => {
  if (!payload) {
    device = undefined;
    return stop();
  }
  const { cameraShape, cameraMirrored } = await invoke("preferences");
  // Alone, the whole picture is recorded, and text in it must stay readable.
  box.dataset.shape = payload.mode === "alone" ? "full" : cameraShape;
  box.classList.toggle("mirrored", payload.mode !== "alone" && cameraMirrored);
  if (payload.device !== device) open(payload.device);
});
