# Issue tracker: GitHub

Use GitHub Issues in [deckly-app/Deckly](https://github.com/deckly-app/Deckly/issues)
for specs and implementation tickets. Use `gh`. Before filing, verify
`gh repo view --json nameWithOwner`. From another checkout, pass
`-R deckly-app/Deckly` explicitly. A Marketplace submission is a plugin
release review in the registry, not a Deckly implementation ticket.

## Specs and tickets

- Publish a spec with `gh issue create --title "..." --body-file -`. For
  multi-part work, make each component spec a child of the overall spec.
- Create a ticket with `gh issue create --parent <spec> --title "..." --body-file -`.
  Apply [triage labels](triage-labels.md) to specs and implementation tickets.
- Link existing children with `gh issue edit <child> --parent <parent>`.
  Record prerequisites with `gh issue edit <ticket> --add-blocked-by <blocker>`.
  A parent groups work; only dependencies determine what must finish first.
- Find candidates with `gh issue list --state open --label ready-for-agent`.
  Read the ticket and its parent specs, including comments, before starting:
  `gh issue view <n> --json title,body,comments,labels,assignees,blockedBy`.
  Skip claimed tickets and tickets with any open blocker. A closed blocker
  can still appear in `blockedBy`.
- On completion, comment with the change, commit, checks and remaining
  limitations using `gh issue comment <n> --body-file -`. Then close the
  completed ticket with `gh issue close <n>`. Leave the parent open until
  its own acceptance criteria are met.

Issue state does not grant permission to merge or release. Follow
[Deckly's approval rules](../../AGENTS.md#6-implementation-workflow).

**PRs as a request surface: no.**

## Wayfinding operations

Use one issue labelled `wayfinder:map` for the map. Its sub-issues are
decisions, not implementation tickets. Give each only its type label:
`wayfinder:research`, `wayfinder:prototype`, `wayfinder:grilling` or
`wayfinder:task`. Use the same native dependencies as above.

Find unclaimed, unblocked decisions in map order, replacing `<map>` with
the parent issue number:

```sh
gh api --paginate 'repos/deckly-app/Deckly/issues/<map>/sub_issues' \
  --jq '.[] | select(.state == "open" and (.assignees | length) == 0 and .issue_dependencies_summary.blocked_by == 0) | [.number, .title] | @tsv'
```

Claim a decision with `gh issue edit <n> --add-assignee @me` before work.
Comment with the resolution, close the decision, then add a short gist and
a link by title to the map's Decisions so far.
