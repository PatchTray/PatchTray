import { TextDecoder } from "node:util";

function decodeCanonicalBase64(value, description) {
  const encoded = value.trim();
  if (
    !encoded ||
    encoded.length % 4 !== 0 ||
    !/^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/.test(
      encoded,
    )
  ) {
    throw new Error(`${description} is not canonical standard base64.`);
  }

  const decoded = Buffer.from(encoded, "base64");
  if (decoded.toString("base64") !== encoded) {
    throw new Error(`${description} has invalid base64 padding.`);
  }

  try {
    return new TextDecoder("utf-8", { fatal: true }).decode(decoded);
  } catch {
    throw new Error(`${description} does not decode to UTF-8 text.`);
  }
}

function normalizedLines(value) {
  return value.replaceAll("\r\n", "\n").trimEnd().split("\n");
}

function assertBase64Line(value, description) {
  if (!/^[A-Za-z0-9+/]+={0,2}$/.test(value)) {
    throw new Error(`${description} contains an invalid base64 line.`);
  }
}

export function decodeTauriPublicKey(encodedPublicKey) {
  const lines = normalizedLines(
    decodeCanonicalBase64(encodedPublicKey, "Tauri updater public key"),
  );
  if (lines.length !== 2 || !lines[0].startsWith("untrusted comment:")) {
    throw new Error(
      "Tauri updater public key must decode to a two-line minisign public key.",
    );
  }
  assertBase64Line(lines[1], "Tauri updater public key");
  return `${lines.join("\n")}\n`;
}

export function decodeTauriSignature(encodedSignature) {
  const lines = normalizedLines(
    decodeCanonicalBase64(encodedSignature, "Tauri updater signature"),
  );
  if (
    lines.length !== 4 ||
    !lines[0].startsWith("untrusted comment:") ||
    !lines[2].startsWith("trusted comment:")
  ) {
    throw new Error(
      "Tauri updater signature must decode to a four-line minisign signature.",
    );
  }
  assertBase64Line(lines[1], "Tauri updater signature");
  assertBase64Line(lines[3], "Tauri updater signature");
  return `${lines.join("\n")}\n`;
}
