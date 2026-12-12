import { ref } from "vue";
import { defineComponent, h, type PropType } from "vue";
import { t } from "../i18n";
import type { CapabilityScope } from "../port/port";
import StudioIcon from "./StudioIcon.vue";

// A switch flipped here answers for this project, not for every project. That
// is the useful default and also the invisible one, so the row that carries an
// exception says so and offers the way back — without it the same list would
// read identically in a project that simply inherited everything.
export const Exception = defineComponent({
  name: "CapabilityException",
  props: {
    onClear: { type: Function as PropType<() => void>, required: true },
    busy: { type: Boolean, required: true },
  },
  setup(props) {
    return () => h("button", {
      class: "exc",
      "data-action": "capability.scope",
      disabled: props.busy,
      title: t("ext.go_back_to_following_the"),
      onClick: () => props.onClear(),
    }, t("ext.this_project_only_2"));
  },
});

const ScopePicker = defineComponent({
  name: "CapabilityScopePicker",
  props: {
    scopes: { type: Array as () => CapabilityScope[], required: true },
    at: { type: String, required: true },
    onPick: { type: Function as PropType<(root: string) => void>, required: true },
  },
  setup(props) {
    const q = ref("");
    const onlyChanged = ref(false);
    const searchable = () => props.scopes.length > 8;
    const shown = () => props.scopes.filter((sc) => {
      if (onlyChanged.value && !sc.overrides) return false;
      const needle = q.value.trim().toLowerCase();
      return !needle || (sc.label || sc.name).toLowerCase().includes(needle) || sc.root.toLowerCase().includes(needle);
    });
    return () => h("div", { class: "scope-pick", role: "listbox" }, [
      searchable() ? h("input", {
        class: "q",
        autofocus: true,
        value: q.value,
        placeholder: t("ext.search_projects"),
        onInput: (e: Event) => { q.value = (e.target as HTMLInputElement).value; },
      }) : null,
      h("button", {
        class: "fl",
        "aria-pressed": onlyChanged.value,
        onClick: () => { onlyChanged.value = !onlyChanged.value; },
      }, t("ext.only_those_with_exceptions")),
      ...shown().map((sc) => h("button", {
        key: sc.key,
        role: "option",
        "aria-selected": sc.root === props.at,
        class: "pk",
        onClick: () => props.onPick(sc.root),
      }, [
        h("span", { class: "nm" }, [
          sc.label || sc.name,
          sc.current ? h("i", { class: "cur" }, t("common.this_session")) : null,
        ]),
        h("span", { class: "pt" }, [
          sc.root,
          sc.repo && (sc.trees ?? 1) > 1 ? ` · ${t("ext.n_worktrees", { n: sc.trees ?? 1 })}` : null,
          !sc.repo ? ` · ${t("ext.not_git")}` : null,
        ]),
        sc.overrides > 0 ? h("i", { class: "ct" }, t("ext.n_exceptions", { n: sc.overrides })) : null,
      ])),
      shown().length === 0 ? h("div", { class: "empty" }, t("ext.no_project_matches")) : null,
    ]);
  },
});

// The project the extension lists answer for, as one pill that opens the list of
// projects. It sits in settings and on the extension page, so choosing is never
// a trip to another page.
export const ScopePill = defineComponent({
  name: "CapabilityScopePill",
  props: {
    scope: { type: Object as () => CapabilityScope, required: true },
    scopes: { type: Array as () => CapabilityScope[], required: true },
    onPick: { type: Function as PropType<(root: string) => void>, required: true },
  },
  setup(props) {
    const open = ref(false);
    return () => h("span", { class: "scopeanchor" }, [
      h("button", {
        type: "button",
        class: "spill who",
        "data-action": "ext.scope",
        "aria-expanded": open.value,
        onClick: () => { open.value = !open.value; },
      }, [
        props.scope.label || props.scope.name,
        h("i", { class: "cv", "aria-hidden": "true" }, [h(StudioIcon, { name: "down" })]),
      ]),
      open.value
        ? h(ScopePicker, {
          scopes: props.scopes,
          at: props.scope.root,
          onPick: (root: string) => {
            open.value = false;
            props.onPick(root);
          },
        })
        : null,
    ]);
  },
});

// Which folder the extension lists answer for. The shell holds several projects
// at once and the pane follows whichever one is in front, so this is chosen on
// purpose here rather than inferred from the tab in front. Worktrees of one
// repository share one answer, and saying how many is what stops "my settings
// vanished on a new branch". Choosing a project manages it without the session
// moving to it.
export const ScopeRow = defineComponent({
  name: "CapabilityScopeRow",
  props: {
    scope: { type: Object as () => CapabilityScope, required: true },
    scopes: { type: Array as () => CapabilityScope[], required: true },
    onPick: { type: Function as PropType<(root: string) => void>, required: true },
  },
  setup(props) {
    return () => {
      const scope = props.scope;
      const shared = scope.repo && (scope.trees ?? 1) > 1;
      return h("div", { class: "scoperow" }, [
        h("div", { class: "srow", "data-setting": "ext-scope" }, [
          h("div", { class: "srow-meta" }, [
            h("span", { class: "srow-name" }, t("ext.manage_which_project")),
            h("span", { class: "srow-desc" }, t("ext.scope_hint")),
          ]),
          h("div", { class: "srow-ctl" }, [
            h(ScopePill, { scope, scopes: props.scopes, onPick: props.onPick }),
          ]),
        ]),
        h("div", { class: "scopeinfo" }, [
          h("span", { class: "pt", title: scope.root }, scope.root),
          scope.branch ? h("span", { class: "br" }, scope.branch) : null,
          h("span", { class: "ds" }, [
            shared ? t("ext.n_worktrees_share_this_setting", { n: scope.trees ?? 1 }) : null,
            !scope.repo ? t("ext.not_a_git_repository_kept") : null,
            scope.overrides ? t("ext.n_settings_apply_only_here", { n: scope.overrides }) : t("ext.no_exceptions_for_this_project"),
          ].filter(Boolean).join(" · ")),
        ]),
      ]);
    };
  },
});

// The extension page names whose list it is only when that is not the running
// project, so the same heading never quietly changes owner.
export const ScopeAway = defineComponent({
  name: "CapabilityScopeAway",
  props: {
    scope: { type: Object as () => CapabilityScope, required: true },
    onBack: { type: Function as PropType<() => void>, required: true },
  },
  setup(props) {
    return () => h("div", { class: "scopeaway", role: "note" }, [
      h("span", t("ext.managing_other_project", { name: props.scope.label || props.scope.name })),
      h("button", {
        type: "button",
        class: "act",
        "data-action": "ext.scope-back",
        onClick: () => props.onBack(),
      }, t("ext.back_to_the_current_project")),
    ]);
  },
});
