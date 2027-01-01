# The fine-tuned Laya against the original

How to get it and use it is in the [main readme](../README.md#the-fine-tuned-laya).

Measured in the app on 25 December 2026, with bots that were not in the training:

| | Original Laya, one set of examples per bot | Original Laya, two sets | **Fine-tuned Laya, two sets** |
|---|---|---|---|
| **Six bots, 1,347 messages by real people** | | | |
| Right action | 71.4% | 75.6% | **80.0%** |
| Decided without the LLM | 43.1% | 51.7% | **54.0%** |
| Of those, wrong | 52 of 580 | 69 of 697 | **46 of 727** |
| **Eight bots, 448 messages written by an LLM** | | | |
| Right action | 65.4% | 71.7% | **83.7%** |
| Decided without the LLM | 58.0% | 50.0% | 50.7% |
| Of those, wrong | 56 of 260 | 26 of 224 | **6 of 227** |
| **Gmail, GitHub and expenses, 177 messages** | | | |
| Right action | 89.3% | 91.5% | 91.5% |
| Decided without the LLM | 72.9% | 72.9% | 63.3% |
| Of those, wrong | 4 of 129 | 3 of 129 | **0 of 112** |
| **Time per message** | | | |
| Mac with M1 | 0.01 s | 0.01 s | 0.3 s |
| Linux, small server with 2 threads | 0.05 s | 0.05 s | 1.5 s |
| Windows, small server with 2 threads | 0.04 s | 0.04 s | 1.0 s |

- **Two sets of examples** are new in 0.2.0: when a bot is built, the LLM is asked a second time for the messages that the first
  set misses. This helps the original Laya too and costs one more LLM request per bot. Build an older bot again to give it the
  second set.
- **Not all of the last column comes from the new weights.** With two sets and only the weights changed it is 78.0%, 82.1% and
  91.5%. The rest is Laya's own answer as a second opinion, and a formula for how sure a decision is.
- **Expect a smaller gain with your own messages.** The messages by real people come from the same public sets as the training
  messages. Other kinds of requests were tested, but the way of writing is alike.
- **In the last group the difference may be chance.** There are too few messages to tell.
- **It is slower,** because it also reads what every action of the bot is for. The two servers are the ones that GitHub builds
  this app on. They were timed with weights of the same size. A computer with more cores should be faster.
- **It is still wrong at times when it is sure.** An action that changes something therefore always needs the LLM's agreement:
  a file, a website, or since version 0.2.1 also a list or note that the bot keeps for you. The LLM can be wrong as well: asked
  about "im out of eggs", it first agreed to take eggs off a shopping list, until its question was made clearer.
