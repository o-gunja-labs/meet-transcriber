import { describe, expect, it } from "vitest";
import { linkJiraMarkdown } from "./jira";

describe("linkJiraMarkdown", () => {
  it("links direct keys and spoken cyrillic aliases without double wrapping", () => {
    const input =
      "Закроем SMDEV-42, посмотрим смдев 128 и Фабрика-7, а [SMDEV-99](https://tasks.example.ru/browse/SMDEV-99) не трогаем.";
    const out = linkJiraMarkdown(
      input,
      "https://tasks.example.ru/",
      ["SMDEV", "FACTORY"],
      { SMDEV: ["смдев"], FACTORY: ["фабрика"] },
    );
    expect(out).toContain("[SMDEV-42](https://tasks.example.ru/browse/SMDEV-42)");
    expect(out).toContain("[SMDEV-128](https://tasks.example.ru/browse/SMDEV-128)");
    expect(out).toContain("[FACTORY-7](https://tasks.example.ru/browse/FACTORY-7)");
    expect(out).toContain("[SMDEV-99](https://tasks.example.ru/browse/SMDEV-99)");
    expect(out).not.toContain("[[SMDEV-99]");
  });

  it("returns original text when baseUrl is empty", () => {
    expect(linkJiraMarkdown("Задача SMDEV-1", null, ["SMDEV"])).toBe("Задача SMDEV-1");
  });
});
