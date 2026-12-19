((renewing) => {
  "use strict";
  const waiting = () => ({ state: "waiting" });
  const pending = () => ({ state: "pending" });
  try {
    const host = String(location.hostname || "").toLowerCase();
    const mainHost = /^(?:(?:www|m)\.)?vk\.(com|ru)$/.test(host);
    if (!mainHost) return waiting();
    const vk = window.vk;
    const userId = Number(vk && vk.id);
    if (!Number.isFinite(userId) || userId <= 0) return waiting();
    const ns = window.__belyashAuth || (window.__belyashAuth = {});
    if (ns.result) return ns.result;
    if (ns.busy) return pending();
    ns.busy = true;

    const classify = (raw) => {
      const type = String((raw && raw.type) || "").toLowerCase();
      const error = String((raw && raw.error) || "").toLowerCase();
      const info = String((raw && (raw.error_info || raw.error_msg)) || "").toLowerCase();
      const code = Number(raw && raw.error_code);
      const text = `${type} ${error} ${info}`;
      if (text.includes("captcha") || code === 14) return "captcha";
      if (text.includes("network") || text.includes("timeout") || text.includes("http")) {
        return "network";
      }
      if (text.includes("unauthorized") || text.includes("not_authorized") || code === 5) {
        return "unauthorized";
      }
      if (raw && raw.type === "login_error") return "unauthorized";
      return "format";
    };

    const normalize = (value) => {
      let raw = value;
      if (
        raw &&
        typeof raw === "object" &&
        !Array.isArray(raw) &&
        raw.data &&
        typeof raw.data === "object"
      ) {
        raw = raw.data;
      }
      if (Array.isArray(raw)) {
        const entries = raw.filter((item) => item && typeof item === "object");
        raw =
          entries.find((item) => item.is_active) ||
          entries.find((item) => item.access_token || item.token) ||
          entries[0];
      }
      if (!raw || typeof raw !== "object") return { state: "error", error: "format" };
      if (raw.is_anonym) return { state: "error", error: "anonymous" };
      if (
        raw.type === "error" ||
        raw.type === "login_error" ||
        raw.type === "network_error" ||
        raw.error ||
        raw.error_info
      ) {
        return { state: "error", error: classify(raw) };
      }
      const token =
        (typeof raw.access_token === "string" && raw.access_token) ||
        (typeof raw.token === "string" && raw.token) ||
        "";
      if (!token) return { state: "error", error: classify(raw) };
      if (token.length < 16 || token.length > 4096 || /[\s\x00-\x1f\x7f]/.test(token)) {
        return { state: "error", error: "format" };
      }
      const positive = (value) => {
        if (typeof value === "string" && /^\d+$/.test(value)) value = Number(value);
        return Number.isFinite(value) && value > 0 ? Math.floor(value) : null;
      };
      const now = Math.floor(Date.now() / 1000);
      let expires = positive(raw.expired_at) ?? positive(raw.expires_at);
      if (expires === null) {
        const ttl = positive(raw.expires_in);
        expires = ttl === null ? positive(raw.expires) : now + ttl;
        if (expires !== null && expires < 1000000000) expires += now;
      }
      if (expires >= 1000000000000) expires = Math.floor(expires / 1000);
      return { state: "done", access_token: token, expires_at: expires };
    };

    const direct = (attempt = 0) => {
      let domain =
        (vk.apiConfigDomains && vk.apiConfigDomains.loginDomain) ||
        (host.endsWith("vk.ru") ? "login.vk.ru" : "login.vk.com");
      domain = String(domain)
        .replace(/^https?:\/\//i, "")
        .replace(/\/.*$/, "")
        .toLowerCase();
      if (domain !== "login.vk.com" && domain !== "login.vk.ru") {
        domain = host.endsWith("vk.ru") ? "login.vk.ru" : "login.vk.com";
      }
      return fetch(`https://${domain}/?act=web_token`, {
        method: "POST",
        mode: "cors",
        credentials: "include",
        headers: { "Content-Type": "application/x-www-form-urlencoded" },
        body: "version=1&app_id=6287487",
      })
        .then((response) => {
          if (!response.ok) throw new Error("http");
          return response.json();
        })
        .then((value) => {
          const parsed = normalize(value);
          if (
            parsed.state === "error" &&
            (parsed.error === "unauthorized" || parsed.error === "network") &&
            attempt < 1
          ) {
            return new Promise((resolve) => setTimeout(resolve, 700)).then(() =>
              direct(attempt + 1),
            );
          }
          return parsed;
        })
        .catch(() => {
          if (attempt < 1) {
            return new Promise((resolve) => setTimeout(resolve, 700)).then(() =>
              direct(attempt + 1),
            );
          }
          return { state: "error", error: "network" };
        });
    };

    const begin = () => {
      // Reuse the normal VK login path on renewal, skipping the cached page
      // value that may have just been rejected by the API.
      const webToken = vk && vk.webToken;
      const flags = vk && vk.pe;
      const webTokenExpires = Number(webToken && webToken.expired_at);
      if (
        !renewing &&
        webToken &&
        flags &&
        flags["frontend.use_bff_webtoken"] &&
        !webToken.is_anonym &&
        typeof webToken.access_token === "string" &&
        webToken.access_token &&
        Number.isFinite(webTokenExpires) &&
        webTokenExpires * 1000 - Date.now() >= 60000
      ) {
        return Promise.resolve(
          normalize({ access_token: webToken.access_token, expires: webToken.expired_at }),
        );
      }
      const api = window.vkApi;
      if (api && typeof api.login === "function") {
        return Promise.resolve()
          .then(() => api.login("web_token"))
          .then(
            (value) => {
              const parsed = normalize(value);
              if (parsed.error === "captcha") return parsed;
              if (parsed.state === "error" || (renewing && (
                parsed.access_token === webToken?.access_token ||
                (parsed.expires_at && parsed.expires_at <= Date.now() / 1000 + 120)
              ))) return direct();
              return parsed;
            },
            () => direct(),
          );
      }
      return direct();
    };

    Promise.resolve().then(begin).then(
      (result) => {
        const value =
          result && typeof result === "object" ? result : { state: "error", error: "format" };
        ns.busy = false;
        ns.result = value;
      },
      () => {
        ns.busy = false;
        ns.result = { state: "error", error: "network" };
      },
    );
    return pending();
  } catch (_) {
    return { state: "error", error: "format" };
  }
})
