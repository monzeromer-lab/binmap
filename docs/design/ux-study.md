# UX study and three options

16 December 2026. The boards are on the design canvas, pages A, B and C.
They use one plain style on purpose, so they compare behaviour, not looks.

## What is wrong today

- The app is organised by engine (Size, Tune, Failure, Perf, Load, Replay),
  not by the question a person arrives with.
- Nine views, each empty until it is run separately.
- Three or four setup steps come before the first useful number.
- At 1600 px wide, 39% of the width is permanent navigation and inspector.
- Nothing shows what changed since last time, or which numbers are out of date.
- Finding, proving and applying one change is split across tabs and dialogs.

## What the research says

| Evidence | What it means here |
|---|---|
| Whyline (Ko and Myers, 2004): in their study, "why" questions about program output cut debugging time by about 7.8 times. 68% of questions were "why didn't", and 85% were about one object. | Answer "why" where the thing is shown. |
| Christakis and Bird (2016, 375 Microsoft developers): the top complaints are wrong checks on by default, bad messages and false positives. | Say what was measured and what was not. Do not flood. |
| Same survey: 21% want results in seconds and 53% will wait minutes. | Show the free answer first. Put a price on the rest, and make it safe to leave. |
| Chrome retired its separate Performance Insights panel and put insights beside the timeline. | Findings belong next to their evidence, not in a separate view. |
| Cash App and Duolingo both track size per change. | Before and after matters as much as the total. |

## The options

All three cover the same 15 steps on the same sample project.

| | A. Worklist | B. Map | C. Bench |
|---|---|---|---|
| Organised by | what to do next | the program itself | builds over time |
| Who leads | the app | you | the last change |
| Best at | coming in cold, fixing things | exploring, learning a codebase | "what did that commit do?" |
| Weak at | open exploration. Bad ranking would hurt it | dense on arrival | one build with no history |

## Scripted check

The same eight jobs were run by script against all three. Every job finished in
every option, using these shortest paths:

| Job | A | B | C |
|---|---|---|---|
| Apply the best build setting | 3 | 3 | 3 |
| Find the line that got slower | 1 | 1 | 1 |
| Find who wrote the value that crashed it | 3 | 3 | 3 |
| Why is regex in here | 2 | 2 | 2 |
| Prove and apply the speed fix | 4 | 4 | 4 |
| Everything known about one crate | 2 | 1 | 2 |
| Undo an applied change | 1 | 1 | 1 |
| Refresh what is out of date | 1 | 1 | 1 |
| **Controls on the home screen** | 13 | 44 | 26 |
| **Words on the home screen** | 162 | 209 | 221 |

Clicks barely separate them. What separates them is how much a person must read
and choose between before the first click. The script knew where to click, so
this says nothing about whether a person would find the path. No people have
tested these yet.

## Recommendation

A, with two pieces borrowed: B's map as its Browse view, with the "why"
questions, and C's before and after strip as its Summary.

The risk is the ranking. If the order is wrong, A fails harder than B or C. It
should stay a simple, visible rule: broken, then slower, then could be better.

**Decided 16 December 2026:** Monzer chose A with both borrowed pieces. Three
looks for it are on the canvas: Slate, Print and Bench. Monzer then chose
Bench, and dark only. The app follows it, with two differences: permissions are
worded the way the engine enforces them, and nothing yet says how many source
files have changed since a measurement.

## Sources

- <https://faculty.washington.edu/ajko/papers/Ko2004Whyline.pdf>
- <https://www.microsoft.com/en-us/research/wp-content/uploads/2016/07/ase-2016.pdf>
- <https://developer.chrome.com/blog/insights-panel-deprecation>
- <https://code.cash.app/reducing-the-size-of-cash-app-for-ios>
- <https://blog.duolingo.com/emerge-tool-app-size>
