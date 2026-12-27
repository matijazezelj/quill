(() => {
  // Runs in the page itself, main frame only, when passkeys or security keys are
  // on: the part of WebAuthn that phones and USB keys need. Nothing here is
  // trusted. quill sets these two when it adds the script.
  const phones = false;
  // A WebKit with its own WebAuthn keeps it, except where that can't work.
  const replace = false;
  if (!window.isSecureContext || (window.PublicKeyCredential && !replace)) return;

  const encode = (source) => {
    const bytes = ArrayBuffer.isView(source)
      ? new Uint8Array(source.buffer, source.byteOffset, source.byteLength)
      : new Uint8Array(source instanceof ArrayBuffer ? source : fail("expected a buffer"));
    let binary = "";
    for (const byte of bytes) binary += String.fromCharCode(byte);
    return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  };
  const decode = (text) =>
    Uint8Array.from(atob(text.replace(/-/g, "+").replace(/_/g, "/")), (c) => c.charCodeAt(0)).buffer;
  const fail = (message) => {
    throw new TypeError(message);
  };
  const MESSAGES = {
    NotAllowedError: "The request was cancelled, timed out or isn't allowed.",
    InvalidStateError: "The passkey or security key is already registered.",
    NotSupportedError: "The request isn't supported.",
    SecurityError: "The page can't use this relying party ID.",
  };
  const error = (name) =>
    name === "TypeError" ? new TypeError("Invalid WebAuthn request") : new DOMException(MESSAGES[name] ?? name, name);

  const waiting = new Map();
  document.addEventListener("quill-key-reply", (e) => {
    const reply = JSON.parse(e.detail);
    waiting.get(reply.id)?.(reply);
  });
  const ask = (ceremony, signal) =>
    new Promise((resolve, reject) => {
      if (signal?.aborted) return reject(signal.reason);
      const id = crypto.randomUUID();
      const send = (type, detail) => document.dispatchEvent(new CustomEvent(type, { detail }));
      const abort = () => {
        waiting.delete(id);
        reject(signal.reason);
        send("quill-key-abort", id);
      };
      waiting.set(id, (reply) => {
        waiting.delete(id);
        signal?.removeEventListener("abort", abort);
        if (reply.ok) resolve(reply.ok);
        else reject(error(reply.error));
      });
      signal?.addEventListener("abort", abort, { once: true });
      send("quill-key-request", JSON.stringify({ id, ceremony }));
    });

  class AuthenticatorResponse {}
  class AuthenticatorAttestationResponse extends AuthenticatorResponse {
  }
  class AuthenticatorAssertionResponse extends AuthenticatorResponse {}
  class PublicKeyCredential extends (window.Credential ?? Object) {
    static async isUserVerifyingPlatformAuthenticatorAvailable() { return false; }
    static async isConditionalMediationAvailable() { return false; }
    static async getClientCapabilities() {
      return {
        conditionalCreate: false, conditionalGet: false, hybridTransport: phones,
        passkeyPlatformAuthenticator: false, userVerifyingPlatformAuthenticator: false,
      };
    }
    static parseCreationOptionsFromJSON(json) {
      return {
        ...json,
        challenge: decode(json.challenge),
        user: { ...json.user, id: decode(json.user.id) },
        excludeCredentials: (json.excludeCredentials ?? []).map((c) => ({ ...c, id: decode(c.id) })),
      };
    }
    static parseRequestOptionsFromJSON(json) {
      return {
        ...json,
        challenge: decode(json.challenge),
        allowCredentials: (json.allowCredentials ?? []).map((c) => ({ ...c, id: decode(c.id) })),
      };
    }
    getClientExtensionResults() { return {}; }
    toJSON() {
      const response = {};
      for (const [key, value] of Object.entries(this.response)) {
        if (value !== null) response[key] = value instanceof ArrayBuffer ? encode(value) : value;
      }
      if (this.response.getTransports) {
        response.transports = this.response.getTransports();
        response.authenticatorData = encode(this.response.getAuthenticatorData());
        response.publicKeyAlgorithm = this.response.getPublicKeyAlgorithm();
        const key = this.response.getPublicKey();
        if (key) response.publicKey = encode(key);
      }
      return {
        id: this.id, rawId: this.id, type: this.type, response,
        authenticatorAttachment: this.authenticatorAttachment,
        clientExtensionResults: this.getClientExtensionResults(),
      };
    }
  }
  const define = (object, values, enumerable = true) => {
    for (const [key, value] of Object.entries(values)) {
      Object.defineProperty(object, key, { value, enumerable, configurable: true });
    }
    return object;
  };
  // Built without running a constructor: the native Credential has none to call.
  const credential = (reply, response, extensions) =>
    define(
      define(Object.create(PublicKeyCredential.prototype), {
        id: reply.id, rawId: decode(reply.id), type: "public-key", authenticatorAttachment: "cross-platform", response,
      }),
      { getClientExtensionResults: () => extensions },
      false,
    );

  const string = (value) => String(value ?? "");
  const need = (value) => (["required", "discouraged"].includes(value) ? value : "preferred");
  const ids = (list) =>
    [...(list ?? [])].filter((c) => c.type === "public-key").map((c) => encode(c.id));

  const create = async (options, signal) => {
    const { rp, user, challenge, pubKeyCredParams } = options;
    if (!rp || !user || !pubKeyCredParams) fail("rp, user and pubKeyCredParams are required");
    const chosen = options.authenticatorSelection ?? {};
    // There's no authenticator built into this browser.
    if (chosen.authenticatorAttachment === "platform") throw error("NotAllowedError");
    const params = [...pubKeyCredParams];
    const algorithms = params.filter((p) => p.type === "public-key").map((p) => Number(p.alg));
    if (params.length && !algorithms.length) throw error("NotSupportedError");
    const reply = await ask({
      type: "create",
      challenge: encode(challenge),
      rp_id: rp.id == null ? null : string(rp.id),
      rp_name: string(rp.name),
      user_id: encode(user.id),
      user_name: string(user.name),
      user_display_name: string(user.displayName),
      algorithms,
      exclude: ids(options.excludeCredentials),
      resident: chosen.residentKey === undefined
        ? (chosen.requireResidentKey ? "required" : "discouraged")
        : need(chosen.residentKey),
      uv: need(chosen.userVerification),
    }, signal);
    const response = define(Object.create(AuthenticatorAttestationResponse.prototype), {
      clientDataJSON: decode(reply.clientDataJSON),
      attestationObject: decode(reply.attestationObject),
    });
    define(response, {
      getTransports: () => [...(reply.transports ?? ["usb"])],
      getAuthenticatorData: () => decode(reply.authenticatorData),
      getPublicKey: () => (reply.publicKey ? decode(reply.publicKey) : null),
      getPublicKeyAlgorithm: () => reply.publicKeyAlgorithm,
    }, false);
    return credential(reply, response, options.extensions?.credProps ? { credProps: { rk: reply.resident } } : {});
  };

  const get = async (options, signal) => {
    const allow = ids(options.allowCredentials);
    if (options.allowCredentials?.length && !allow.length) throw error("NotAllowedError");
    const reply = await ask({
      type: "get",
      challenge: encode(options.challenge),
      rp_id: options.rpId == null ? null : string(options.rpId),
      allow,
      uv: need(options.userVerification),
    }, signal);
    return credential(reply, define(Object.create(AuthenticatorAssertionResponse.prototype), {
      clientDataJSON: decode(reply.clientDataJSON),
      authenticatorData: decode(reply.authenticatorData),
      signature: decode(reply.signature),
      userHandle: reply.userHandle ? decode(reply.userHandle) : null,
    }), {});
  };

  define(window, { PublicKeyCredential, AuthenticatorResponse, AuthenticatorAttestationResponse, AuthenticatorAssertionResponse }, false);
  const native = navigator.credentials;
  const container = native ?? {};
  const other = (name) => async (options) =>
    native ? Object.getPrototypeOf(native)[name].call(native, options) : name === "get" ? null : Promise.reject(error("NotSupportedError"));
  const [otherCreate, otherGet] = [other("create"), other("get")];
  define(container, {
    create: async (options) =>
      options?.publicKey ? create(options.publicKey, options.signal) : otherCreate(options),
    get: async (options) => {
      if (!options?.publicKey) return otherGet(options);
      if (options.mediation === "conditional") throw error("NotSupportedError");
      return get(options.publicKey, options.signal);
    },
  });
  if (!native) {
    define(container, { store: async () => { throw error("NotSupportedError"); }, preventSilentAccess: async () => {} });
    define(Navigator.prototype, { credentials: container });
  }
})();
