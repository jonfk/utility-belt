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
