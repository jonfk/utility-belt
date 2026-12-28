import { expect, test } from "vite-plus/test";
import { slugify } from "../src/lib/slug";

test("slugify lowercases and replaces other runs with a dash", () => {
  expect(slugify("Work")).toBe("work");
  expect(slugify("Person 1")).toBe("person-1");
  expect(slugify("  Work / Personal!! ")).toBe("work-personal");
  expect(slugify("Café Été")).toBe("cafe-ete");
  expect(slugify("a--b")).toBe("a-b");
  expect(slugify("***")).toBe("");
});

// The daemon slugs names too (src/slug.rs) to keep them unique; these are the
// same cases as its test, so the two sides cannot drift apart unnoticed.
test("slugify agrees with the daemon beyond Latin-1", () => {
  expect(slugify("Łódź")).toBe("odz");
  expect(slugify("Čeština")).toBe("cestina");
  expect(slugify("Ｗork")).toBe("work");
  expect(slugify("ﬁle №5")).toBe("file-o5");
  expect(slugify("İstanbul")).toBe("istanbul");
  expect(slugify("日本語")).toBe("");
});
