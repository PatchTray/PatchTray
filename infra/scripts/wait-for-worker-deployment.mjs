const url = process.env.DEPLOYMENT_PROBE_URL;
const expectedCommit = process.env.EXPECTED_COMMIT;
const expectedStatus = Number(process.env.EXPECTED_STATUS);
const allowedHosts = new Set([
  "download.patchtray.io",
  "download-staging.patchtray.io",
  "release-auth.patchtray.io",
  "release-auth-staging.patchtray.io",
]);

let parsed;
try { parsed = new URL(url); } catch { throw new Error("DEPLOYMENT_PROBE_URL is invalid."); }
if (parsed.protocol !== "https:" || !allowedHosts.has(parsed.hostname) || parsed.username || parsed.password || parsed.port) {
  throw new Error("DEPLOYMENT_PROBE_URL is outside the reviewed PatchTray Worker origins.");
}
if (!/^[a-f0-9]{40}$/.test(expectedCommit ?? "") || !Number.isInteger(expectedStatus) || expectedStatus < 100 || expectedStatus > 599) {
  throw new Error("Expected deployment commit or status is invalid.");
}

for (let attempt = 1; attempt <= 120; attempt += 1) {
  try {
    const probe = new URL(parsed);
    if (probe.hostname.startsWith("download")) probe.searchParams.set("deployment_probe", `${Date.now()}-${attempt}`);
    const response = await fetch(probe, { cache: "no-store", redirect: "error" });
    if (response.status === expectedStatus && response.headers.get("x-patchtray-deployment-commit") === expectedCommit) {
      console.log(`Verified deployment commit ${expectedCommit}.`);
      process.exit(0);
    }
  } catch (error) {
    if (attempt === 120) throw error;
  }
  if (attempt % 12 === 0) console.log(`Still waiting for deployment commit ${expectedCommit} (${attempt}/120).`);
  await new Promise((resolve) => setTimeout(resolve, 5_000));
}

throw new Error(`Deployment commit ${expectedCommit} was not observed within 10 minutes.`);
