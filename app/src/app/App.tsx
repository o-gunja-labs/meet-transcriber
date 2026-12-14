import { type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import { useCategories } from "../state/useCategories";
import { useLibrary } from "../state/useLibrary";
import { usePeople } from "../state/usePeople";
import { useResident } from "../state/useResident";
import { RecordingsList, useToday } from "../features/recordings/RecordingsList";
import { LibraryEmpty } from "../features/recordings/LibraryEmpty";
import { LibraryHome } from "../features/recordings/LibraryHome";
import { VoicesPane } from "../features/voices/VoicesPane";
import { SettingsPane, type SettingsGuard } from "../features/settings/SettingsPane";
import { RecordingCard } from "../features/card/RecordingCard";
import type { FindRequest } from "../features/card/TranscriptView";
import type { ChatUpdatedEvent } from "../lib/types";
import { loadCategoryFilter, NO_CATEGORY, saveCategoryFilter } from "../lib/categories";
import { effectiveQuery, refreshDates, withGroupScope, type Chip } from "../lib/libraryQuery";
import { searchable } from "../lib/search";
import {
  initialRecording, initialSection, onOpenRecording, onOpenSection, onSettingsCloseGuard, setSettingsDirty,
  settingsCloseAck, settingsCloseGo, settingsCloseStay,
} from "../lib/shell";
import { EmptyState, OfflineState } from "../ui/EmptyState";
import { Button } from "../ui/Button";
import { ConfirmDialog } from "../ui/ConfirmDialog";
import { Wizard } from "../features/wizard/Wizard";
import { useWizardGate } from "../features/wizard/useWizardGate";
import { TermsGate } from "../features/legal/TermsGate";
import { STORAGE_MISSING_TITLE, StorageMissing } from "../features/settings/StorageMissing";
import { StorageNotices } from "../features/settings/StorageNotices";
import { GroupsLayer } from "../features/groups/GroupsLayer";
import { groupEmptyState } from "../features/groups/GroupHeader";
import { useGroupsUi } from "../features/groups/useGroupsUi";
import { Nav, type Section } from "./Nav";
import { RecordingBadge, RecordingWarnings } from "./RecordingBadge";
import { useAppearance } from "../theme/useAppearance";
import { ShellResize } from "./ShellResize";

export function App() {
  /** Раздел настроек, куда просили перейти: адрес `?section=`, событие оболочки, карточка. */
  const [settingsPart, setSettingsPart] = useState<{ part: string; n: number } | undefined>(() => {
    const part = initialSection();
    return part ? { part, n: 0 } : undefined;
  });
  const [section, setSection] = useState<Section>(() => (settingsPart ? "settings" : "recordings"));
  const [q, setQ] = useState("");
  const [selected, setSelected] = useState<string | null>(() => initialRecording());
  /** Запись открыта из поиска по записям: тот же запрос — в поиск по расшифровке. */
  const [find, setFind] = useState<FindRequest | null>(null);
  const findN = useRef(0);
  /** Запись изменили в списке (название, выгрузка): открытая карточка перечитывается. */
  const [cardTick, setCardTick] = useState(0);
  const resident = useResident();
  // Оформление (тема, палитра, северное сияние): кеш → настройки резидента → другие окна.
  const look = useAppearance(resident.endpoint ?? null);
  // Категории правят в настройках: из них вернулись — список перечитывается.
  const categories = useCategories(resident.endpoint ?? null, section === "settings");
  /** Фильтр списка по категориям (запоминается в этом окне); пусто — все записи. */
  const [catFilter, setCatFilter] = useState<string[]>(loadCategoryFilter);
  useEffect(() => saveCategoryFilter(catFilter), [catFilter]);
  // Удалённые из настроек категории в фильтре не участвуют — но только когда список уже пришёл.
  const activeFilter = useMemo(() => (categories.loaded
    ? catFilter.filter((k) => k === NO_CATEGORY || categories.list.some((c) => c.id === k)) : catFilter),
  [catFilter, categories.loaded, categories.list]);
  // Поиск: текст строки и метки условий (lib/libraryQuery). Метки — на сеанс; категории
  // запоминаются (выше). Группы — одно состояние (features/groups/useGroupsUi): кнопка-список над
  // списком записей, область списка (withGroupScope), меню, перетаскивание; их список — и для меток `группа:`.
  const [chips, setChips] = useState<Chip[]>([]);
  // «Сегодня» — как у списка (useToday): после полуночи и метки «Сегодня», «Эта неделя» — заново.
  const today = useToday();
  useEffect(() => setChips((cur) => refreshDates(cur, today)), [today]);
  // Счётчики групп — при том же поиске и условиях, кроме самих групп (как «Фильтры»). Разбор без
  // списка групп: `группа:` здесь не нужна (и в текст поиска не уходит), а список групп — из
  // useGroupsUi, которому эти счётчики и нужны.
  const counted = useMemo(() => effectiveQuery(q, chips, activeFilter,
    { categories: categories.list, groups: [], now: today }), [q, chips, activeFilter, categories.list, today]);
  const countFilter = useMemo(() => {
    const { groups: _groups, ...rest } = counted.filter;
    return rest;
  }, [counted.filter]);
  const refreshLibrary = useRef(() => {});
  const groupsUi = useGroupsUi(resident.endpoint ?? null, resident.contentTick, counted.q, countFilter,
    () => refreshLibrary.current());
  const groupRefs = groupsUi.supported === false ? null : groupsUi.groups;
  const query = useMemo(() => effectiveQuery(q, chips, activeFilter,
    { categories: categories.list, groups: groupRefs ?? [], now: today }),
  [q, chips, activeFilter, categories.list, groupRefs, today]);
  // Список — в области группы из кнопки-списка над ним; метки `группа:` сужают внутри неё.
  const libraryFilter = useMemo(() => withGroupScope(query.filter, groupsUi.libraryScope),
    [query.filter, groupsUi.libraryScope]);
  // С задержкой — только набор текста (`q`); область, метки и «Фильтры» — сразу.
  const library = useLibrary(resident.endpoint ?? null, query.q, resident.libraryTick, resident.contentTick,
    libraryFilter, q);
  refreshLibrary.current = () => void library.refresh();
  const { people, refresh: refreshPeople, avatarVersion, bumpAvatar } = usePeople(resident.endpoint ?? null, resident.doneTick);
  const offline = resident.status === "offline";
  const gate = useWizardGate(resident.status, resident.endpoint ?? null);
  const recording = resident.snapshot?.status === "recording" || resident.snapshot?.live?.active === true;
  // Совсем пустая библиотека (макет EMPTY): ни записей, ни групп, ни поиска, ни условий (категории —
  // тоже метки `query.chips`), ни пустой группы — сияние на всё окно вместо списка и LibraryHome.
  // Группы есть, ещё не прочитаны или не прочитались («Группы недоступны» с повтором) — список остаётся;
  // библиотека не загрузилась — тоже список: там ошибка, а «Записей пока нет» было бы неправдой.
  const bareLibrary = section === "recordings" && !offline && !!resident.endpoint && !selected
    && !library.loading && !library.error && library.items.length === 0 && !q && query.chips.length === 0
    && groupsUi.supported !== null && !groupRefs?.length && groupEmptyState(groupsUi, q) === null;

  /** Несохранённое в настройках: SettingsPane кладёт сюда список разделов и save. */
  const settingsGuard = useRef<SettingsGuard | null>(null);
  /** Уход из настроек ждёт ответа «Сохранить / Не сохранять / Остаться». */
  const [leaving, setLeaving] = useState<{ go: () => void; stay?: () => void } | null>(null);
  const sectionRef = useRef(section);
  sectionRef.current = section;
  /** Переход из настроек куда-то ещё — через вопрос, если там несохранённое. */
  const leaveSettings = (go: () => void) => {
    if (sectionRef.current === "settings" && settingsGuard.current?.dirty.length) setLeaving({ go });
    else go();
  };

  const openRecording = (id: string) => leaveSettings(() => { setSelected(id); setFind(null); setSection("recordings"); });
  const selectFromList = (id: string) => {
    setSelected(id);
    // В карточку — только текст: префиксы (`группа:`…) её поиск прочёл бы как слова.
    setFind(searchable(query.find) ? { q: query.find, t: null, n: ++findN.current } : null);
  };
  const openHit = (id: string, t: number) => {
    setSelected(id);
    setFind({ q: query.find, t, n: ++findN.current });
  };
  const select = (s: Section) => {
    if (s === "settings") { setSettingsPart(undefined); setSection(s); return; }
    leaveSettings(() => { setSettingsPart(undefined); setSection(s); });
  };
  // Номер растёт с каждой просьбой: повторная возвращает в раздел, даже если он уже запрошен.
  const openSettings = (part: string) => {
    setSettingsPart((cur) => ({ part, n: (cur?.n ?? 0) + 1 }));
    setSection("settings");
  };

  // Чат ассистента открытой записи изменился (после встречи) — вкладке «Ассистент».
  const chatEvent = resident.lastEvent?.kind === "chat.updated" && (resident.lastEvent as ChatUpdatedEvent).id === selected
    ? resident.lastEvent as ChatUpdatedEvent : null;

  // Открытая запись изменилась в фоне (обрезка, выгрузка в базу знаний) — карточка перечитывается.
  const changed = resident.lastEvent?.kind === "recording.updated" ? resident.lastEvent : null;
  useEffect(() => {
    if (changed && changed.id === selected) setCardTick((n) => n + 1);
  }, [changed, selected]);

  // В «Голоса» — со свежей базой: её меняют и расшифровки, и карточки записей.
  useEffect(() => {
    if (section === "voices") void refreshPeople();
  }, [section, refreshPeople]);

  // Клик по уведомлению: оболочка присылает id записи (подписка одна — вопрос о настройках через ref).
  const leaveRef = useRef(leaveSettings);
  leaveRef.current = leaveSettings;
  const selectRef = useRef(select);
  selectRef.current = select;

  // Глобальные шорткаты разделов: ⌘1 / Ctrl+1 (Записи), ⌘2 / Ctrl+2 (Голоса), ⌘3 или ⌘, / Ctrl+, (Настройки).
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey) || e.altKey || e.shiftKey || e.defaultPrevented) return;
      if (e.code === "Digit1") { e.preventDefault(); selectRef.current("recordings"); }
      else if (e.code === "Digit2") { e.preventDefault(); selectRef.current("voices"); }
      else if (e.code === "Digit3" || e.code === "Comma") { e.preventDefault(); selectRef.current("settings"); }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  // Крестик главного окна при несохранённых настройках: оболочка придержала
  // закрытие и спрашивает — тот же вопрос; ответ уходит обратно в оболочку.
  // Страница молчит (зависла) — оболочка закроет окно сама через 2 с.
  useEffect(() => {
    let off: (() => void) | null = null;
    let gone = false;
    onSettingsCloseGuard(() => {
      if (sectionRef.current !== "settings" || !settingsGuard.current?.dirty.length) {
        void settingsCloseGo();
        return;
      }
      void settingsCloseAck();
      setLeaving({ go: () => void settingsCloseGo(), stay: () => void settingsCloseStay() });
    })
      .then((stop) => { if (gone) stop(); else off = stop; })
      .catch((cause) => console.warn("settings-close-guard:", cause));
    return () => { gone = true; off?.(); };
  }, []);
  useEffect(() => {
    let unlisten: (() => void) | null = null;
    let gone = false;
    onOpenRecording((id) => leaveRef.current(() => { setSelected(id); setFind(null); setSection("recordings"); }))
      .then((off) => { if (gone) off(); else unlisten = off; })
      .catch((cause) => console.warn("open-recording:", cause));
    return () => { gone = true; unlisten?.(); };
  }, []);

  // Оболочка просит раздел настроек (окно уже открыто — иначе пришло бы `?section=`).
  useEffect(() => {
    let unlisten: (() => void) | null = null;
    let gone = false;
    onOpenSection((part) => {
      setSettingsPart((cur) => ({ part, n: (cur?.n ?? 0) + 1 }));
      setSection("settings");
    })
      .then((off) => { if (gone) off(); else unlisten = off; })
      .catch((cause) => console.warn("open-section:", cause));
    return () => { gone = true; unlisten?.(); };
  }, []);

  // Условия использования — поверх всего окна, и мастера тоже. У мастера свой шаг условий:
  // пока он открыт, заслонка ждёт, а после него перечитывает настройки.
  const terms = (content: ReactNode) => (
    <TermsGate endpoint={resident.endpoint ?? null} deferred={gate.wizard !== null}
      snapshot={resident.snapshot ?? null} onSnapshot={resident.applySnapshot}>{content}</TermsGate>
  );

  if (gate.wizard) {
    return terms(
      <Wizard start={gate.wizard} engine={gate.engine} endpoint={resident.endpoint ?? null} recording={recording}
        onRefreshEngine={gate.refreshEngine} onInstallStarted={gate.installStarted} onClose={gate.close} />,
    );
  }

  // Без движка резидент не запустится: вместо «перезапускаю» — предложение поставить.
  // Папки движка и моделей нет (диск отключён) — выбор человека, а не переустановка.
  const offlineList = gate.storageMissing ? <EmptyState title={STORAGE_MISSING_TITLE} />
    : gate.engineMissing ? <EmptyState title="Движок не установлен" /> : <OfflineState />;
  const offlineDetail = gate.storageMissing ? <StorageMissing /> : gate.engineMissing ? (
    <EmptyState title="Движок не установлен" hint="Без него приложение не записывает и не расшифровывает встречи."
      action={<Button variant="primary" onClick={() => gate.open("engine")}>Установить</Button>} />
  ) : <OfflineState />;

  return terms(
    // Шапки нет (0.4): кнопка записи и предупреждения — в рейке, группы встреч — кнопкой-списком
    // над списком записей (features/groups/GroupsPicker).
    <div className="app">
      <Nav section={section} onSelect={select}
        record={<RecordingBadge endpoint={resident.endpoint ?? null} snapshot={resident.snapshot ?? null}
          snapshotAt={resident.snapshotAt} online={resident.status === "online"}
          onSnapshot={resident.applySnapshot} />}
        alerts={<RecordingWarnings endpoint={resident.endpoint ?? null} snapshot={resident.snapshot ?? null}
          online={resident.status === "online"} />} />
      <div className="panes">
        {section === "recordings" && !bareLibrary && (
          <div className="pane-list" data-pane="list">
            {offline ? offlineList : <RecordingsList
              selected={selected}
              onSelect={selectFromList}
              onOpenHit={openHit}
              onChanged={(id) => { if (id === selected) setCardTick((n) => n + 1); }}
              onDeleting={(id) => { if (id === selected) setSelected(null); }}
              library={library}
              resident={resident}
              q={q}
              onQ={setQ}
              chips={chips}
              onChips={setChips}
              groups={groupRefs}
              categories={categories.list}
              categoryFilter={activeFilter}
              onCategoryFilter={setCatFilter}
              onOpenSettings={openSettings}
              groupsUi={groupsUi}
              searchPlaceholder={groupsUi.scopeName ? `Поиск в «${groupsUi.scopeName}»` : undefined}
            />}
          </div>
        )}
        <main className="pane-detail" data-pane="detail">
          {offline ? (
            offlineDetail
          ) : section === "voices" && resident.endpoint ? (
            <VoicesPane
              endpoint={resident.endpoint}
              people={people}
              avatarVersion={avatarVersion}
              onAvatar={(name) => { bumpAvatar(name); void refreshPeople(); }}
              onChanged={() => void refreshPeople()}
              onOpenRecording={openRecording}
              onOpenSettings={openSettings}
            />
          ) : section === "settings" && resident.endpoint ? (
            <SettingsPane endpoint={resident.endpoint} recordingsDir={resident.snapshot?.recordings_dir ?? null}
              initial={settingsPart?.part} initialTick={settingsPart?.n} guardRef={settingsGuard}
              appearance={look.appearance} onAppearance={look.preview}
              onDirtyChange={(dirty) => void setSettingsDirty(dirty)}
              // Мастер заменяет окно целиком: несохранённое — через тот же вопрос.
              onRunWizard={(step) => leaveSettings(() => gate.open(step ?? "hardware"))} />
          ) : bareLibrary ? (
            <LibraryEmpty endpoint={resident.endpoint ?? null} snapshot={resident.snapshot ?? null}
              onSnapshot={resident.applySnapshot} onImported={() => void library.refresh()} />
          ) : selected && resident.endpoint ? (
            <RecordingCard
              key={selected}
              id={selected}
              endpoint={resident.endpoint}
              jobs={library.jobs}
              chatEvent={chatEvent}
              snapshot={resident.snapshot ?? null}
              people={people}
              avatarVersion={avatarVersion}
              onPeopleChanged={() => void refreshPeople()}
              onOpenSettings={openSettings}
              find={find}
              categories={categories.loaded ? categories.list : undefined}
              refreshKey={cardTick}
              onSnapshot={resident.applySnapshot}
              onChanged={() => void library.refresh()}
              onDeleted={() => { setSelected(null); void library.refresh(); }}
            />
          ) : library.items.length > 0 || (!library.loading && groupsUi.supported !== null) ? (
            // Ничего не выбрано, а записи есть (или идёт поиск): «Записи», новая встреча, последняя.
            // Пустой список, пока библиотека или группы читаются, — ещё не ответ: вдруг это «Записей пока нет».
            <LibraryHome endpoint={resident.endpoint ?? null} snapshot={resident.snapshot ?? null}
              items={library.items} jobs={library.jobs} onOpen={selectFromList}
              onSnapshot={resident.applySnapshot} onImported={() => void library.refresh()} />
          ) : null}
        </main>
      </div>
      <ShellResize list={section === "recordings" && !bareLibrary} />
      {/* Итог переноса движка и моделей, остатки в общем кэше, прерванный перенос — где бы ни был человек. */}
      {resident.endpoint && resident.status === "online" && (
        <StorageNotices endpoint={resident.endpoint} onOpenEngine={() => openSettings("asr#engine")} />
      )}
      <GroupsLayer ui={groupsUi} />
      {leaving && (
        <LeaveSettings guard={settingsGuard.current} onStay={() => { leaving.stay?.(); setLeaving(null); }}
          onLeave={() => { const { go } = leaving; setLeaving(null); go(); }} />
      )}
    </div>,
  );
}

/** «Сохранить / Не сохранять / Остаться» при уходе из настроек с несохранённым. */
function LeaveSettings({ guard, onStay, onLeave }: {
  guard: SettingsGuard | null; onStay: () => void; onLeave: () => void;
}) {
  const list = guard?.dirty ?? [];
  const where = `${list.length === 1 ? "разделе" : "разделах"} ${list.map((t) => `«${t}»`).join(", ")}`;
  const canSave = guard?.canSave ?? false;
  // «Остаться», пока идёт сохранение, — и после сохранения никуда не уходим.
  const open = useRef(true);
  // Под StrictMode (dev) эффект снимается и ставится снова — отметку «открыт» вернуть.
  useEffect(() => {
    open.current = true;
    return () => { open.current = false; };
  }, []);
  return (
    <ConfirmDialog title="Сохранить изменения в настройках?" cancelLabel="Остаться" danger={false}
      message={canSave ? `Есть несохранённые изменения в ${where}.`
        : `В ${where} есть ошибки — сохранить не получится. Исправьте их или уйдите без сохранения.`}
      alt={{ label: "Не сохранять", danger: true, onClick: onLeave }}
      confirmLabel={canSave ? "Сохранить" : "Исправить"}
      onCancel={onStay}
      onConfirm={async () => {
        if (!canSave || !guard) { onStay(); return; }
        const saved = await guard.save();
        if (!open.current) return;
        if (saved) onLeave();
        else onStay();
      }} />
  );
}
