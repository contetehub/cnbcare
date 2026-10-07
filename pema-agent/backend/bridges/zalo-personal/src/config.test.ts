import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { ConfigError, loadConfig } from "./config.js";

const SECRET = "a-secret-of-sixteen+";

describe("config: environment of the bridge", () => {
  describe("given an empty environment", () => {
    it("boot_is_refused_because_the_secret_is_always_required", () => {
      assert.throws(() => loadConfig({}), ConfigError);
    });
  });

  describe("given only the secret", () => {
    it("the_documented_defaults_apply_and_there_is_no_enabled_flag", () => {
      const config = loadConfig({ PEMA_ZALO_BRIDGE_SECRET: SECRET });
      assert.equal("enabled" in config, false);
      assert.equal(config.secret, SECRET);
      assert.equal(config.host, "127.0.0.1");
      assert.equal(config.port, 8200);
      assert.equal(config.apiBaseUrl, "http://localhost:8000/api/v1");
      assert.equal(config.timezone, "Asia/Ho_Chi_Minh");
      assert.equal(config.maxProactivePerDayPerAccount, 100);
      assert.equal(config.maxSendsPerMinutePerAccount, 20);
      assert.equal(config.blockAfterRejectedSends, 5);
    });
  });

  describe("given the secret", () => {
    it("boot_is_refused_without_a_secret", () => {
      assert.throws(() => loadConfig({ PEMA_ZALO_BRIDGE_SECRET: "" }), ConfigError);
    });

    it("boot_is_refused_with_a_secret_shorter_than_16_characters", () => {
      assert.throws(() => loadConfig({ PEMA_ZALO_BRIDGE_SECRET: "short" }), ConfigError);
    });

    it("the_error_never_contains_the_secret", () => {
      const attempt = (): unknown => loadConfig({ PEMA_ZALO_BRIDGE_SECRET: "tiny-secret" });
      assert.throws(attempt, (err: Error) => !err.message.includes("tiny-secret"));
    });

    it("a_secret_of_16_characters_is_accepted", () => {
      const config = loadConfig({ PEMA_ZALO_BRIDGE_SECRET: SECRET });
      assert.equal(config.secret, SECRET);
    });
  });

  describe("given overrides", () => {
    it("numbers_urls_and_time_zone_are_read", () => {
      const config = loadConfig({
        PEMA_ZALO_BRIDGE_SECRET: SECRET,
        PEMA_ZALO_BRIDGE_PORT: "9001",
        PEMA_API_BASE_URL: "https://api.example.test/api/v1/",
        PEMA_BOT_TIMEZONE: "UTC",
        ZALO_BRIDGE_MAX_PROACTIVE_PER_DAY_PER_ACCOUNT: "7",
        ZALO_BRIDGE_MAX_SENDS_PER_MINUTE_PER_ACCOUNT: "3",
        ZALO_BRIDGE_BLOCK_AFTER_REJECTED_SENDS: "2",
        ZALO_BRIDGE_LOG_LEVEL: "debug",
      });
      assert.equal(config.port, 9001);
      assert.equal(config.apiBaseUrl, "https://api.example.test/api/v1");
      assert.equal(config.timezone, "UTC");
      assert.equal(config.maxProactivePerDayPerAccount, 7);
      assert.equal(config.maxSendsPerMinutePerAccount, 3);
      assert.equal(config.blockAfterRejectedSends, 2);
      assert.equal(config.logLevel, "debug");
    });

    it("an_invalid_number_or_time_zone_or_url_is_refused", () => {
      const base = { PEMA_ZALO_BRIDGE_SECRET: SECRET };
      assert.throws(() => loadConfig({ ...base, PEMA_ZALO_BRIDGE_PORT: "0" }), ConfigError);
      assert.throws(() => loadConfig({ ...base, PEMA_ZALO_BRIDGE_PORT: "70000" }), ConfigError);
      assert.throws(
        () => loadConfig({ ...base, ZALO_BRIDGE_BLOCK_AFTER_REJECTED_SENDS: "x" }),
        ConfigError,
      );
      assert.throws(() => loadConfig({ ...base, PEMA_BOT_TIMEZONE: "Mars/Olympus" }), ConfigError);
      assert.throws(() => loadConfig({ ...base, PEMA_API_BASE_URL: "not a url" }), ConfigError);
    });
  });
});
