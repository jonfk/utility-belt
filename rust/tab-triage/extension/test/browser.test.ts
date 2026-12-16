import { expect, test } from "vite-plus/test";
import { detectBrowser } from "../src/lib/browser";

const brands = (...names: string[]) => names.map((brand) => ({ brand, version: "130" }));

test("navigator.brave means Brave", () => {
  expect(detectBrowser({ brave: true, brands: brands("Chromium", "Not_A Brand") })).toBe("Brave");
});

test("known brands win over Chromium; made-up brands are ignored", () => {
  expect(detectBrowser({ brave: false, brands: brands("Not)A;Brand", "Google Chrome", "Chromium") })).toBe(
    "Google Chrome",
  );
  expect(detectBrowser({ brave: false, brands: brands("Microsoft Edge", "Not/A)Brand", "Chromium") })).toBe(
    "Microsoft Edge",
  );
  expect(detectBrowser({ brave: false, brands: brands("Chromium", "Brave", "Not A(Brand") })).toBe("Brave");
  expect(detectBrowser({ brave: false, brands: brands("Chromium", "Opera", "Not.A/Brand") })).toBe("Opera");
});

test("an unknown brand is reported as is; plain Chromium as Chromium", () => {
  expect(detectBrowser({ brave: false, brands: brands("Not_A Brand", "Chromium", "Arc") })).toBe("Arc");
  expect(detectBrowser({ brave: false, brands: brands("Not_A Brand", "Chromium") })).toBe("Chromium");
});

test("nothing to go on is null", () => {
  expect(detectBrowser({ brave: false, brands: undefined })).toBeNull();
  expect(detectBrowser({ brave: false, brands: [] })).toBeNull();
  expect(detectBrowser({ brave: false, brands: brands("Not;A=Brand") })).toBeNull();
});
