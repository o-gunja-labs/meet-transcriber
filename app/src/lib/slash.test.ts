import { describe, expect, it } from "vitest";
import { matchSlashSuggestions, parseSlashQuery } from "./slash";
import type { HarnessCommand } from "./types";

const SAMPLE_COMMANDS: HarnessCommand[] = [
  { name: "summary", hint: "", description: "Краткие итоги", source: "meet" },
  { name: "model", hint: "[модель]", description: "Сменить модель", source: "meet" },
  { name: "plan", hint: "[задача]", description: "Пошаговое планирование", source: "cli" },
  {
    name: "newbug",
    hint: "[описание]",
    description: "Оформить баг в Jira-проект SMDEV",
    source: "skill",
    plugin: "tasks-powers",
  },
  {
    name: "supreply",
    hint: "[заявка]",
    description: "Разобрать заявку поддержки",
    source: "skill",
    plugin: "integrator-powers",
  },
];

describe("slash commands & harness skills matching", () => {
  it("parses slash queries and ignores escaped // or text with spaces", () => {
    expect(parseSlashQuery("/")).toBe("");
    expect(parseSlashQuery("/new")).toBe("new");
    expect(parseSlashQuery("  /plan")).toBe("plan");
    expect(parseSlashQuery("//literal")).toBeNull();
    expect(parseSlashQuery("/newbug ошибка")).toBeNull();
    expect(parseSlashQuery("обычный вопрос")).toBeNull();
  });

  it("matches commands and skills by prefix, substring, description and plugin", () => {
    const all = matchSlashSuggestions(SAMPLE_COMMANDS, "/");
    expect(all.map((x) => x.rawName)).toEqual(["summary", "model", "plan", "newbug", "supreply"]);

    const byPrefix = matchSlashSuggestions(SAMPLE_COMMANDS, "/new");
    expect(byPrefix).toHaveLength(1);
    expect(byPrefix[0]).toMatchObject({
      name: "/newbug",
      tag: "tasks-powers",
      sendOnSelect: false,
      completionText: "/newbug ",
    });

    const byDesc = matchSlashSuggestions(SAMPLE_COMMANDS, "/jira");
    expect(byDesc.map((x) => x.rawName)).toEqual(["newbug"]);

    const byPlugin = matchSlashSuggestions(SAMPLE_COMMANDS, "/integrator");
    expect(byPlugin.map((x) => x.rawName)).toEqual(["supreply"]);

    const noArgMeet = matchSlashSuggestions(SAMPLE_COMMANDS, "/sum");
    expect(noArgMeet[0]).toMatchObject({
      name: "/summary",
      sendOnSelect: true,
      completionText: "/summary",
    });
  });
});
