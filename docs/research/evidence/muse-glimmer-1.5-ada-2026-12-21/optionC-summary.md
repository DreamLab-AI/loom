## nospec  VRAM GPU1: 36859 MiB
[code] gen 1024 tok @ 29.1 tok/s | prompt 174 @ 981 tok/s | draft acc -/- | reasoning 576 chars | finish length
   content: ```python import re from datetime import datetime, timedelta, timezone  # RFC 3339:  YYYY-MM-DD[Tt]HH:MM:SS[.fraction](Z|z|±HH:MM) _RFC3339_RE = re.compile(     r"""     ^     (?P<year>\d{4})-(?P<month>\d{2})-(?P<day>\d{2})     [Tt]     (?P<hour>\d{2}):(?P<minute>\d{2}):(?P<second>\d{2})     (?:\.(?
[prose] gen 1024 tok @ 29.0 tok/s | prompt 28 @ 246 tok/s | draft acc -/- | reasoning 756 chars | finish length
   content: Elias Thorne had kept the light on Gull Rock for thirty-one years. The lighthouse was not a building so much as a promise: that someone would be awake when the sea was not. He knew the gulls by their calls, the fog by its smell, and the wind by the way it rattled the iron door before it ever touched
[tools] gen 76 tok @ 29.0 tok/s | prompt 668 @ 1749 tok/s | draft acc -/- | reasoning 48 chars | finish tool_calls
   tool_calls: [{"type": "function", "function": {"name": "get_weather", "arguments": "{\"city\":\"Leeds\"}"}, "id": "34EPbzNRvM4qnf9UFFnF5CVd6pZEfpHg"}]
[think-off] gen 2 tok @ 26.9 tok/s | prompt 168 @ 999 tok/s | draft acc -/- | reasoning 0 chars | finish stop
   content: 391
[effort-high] gen 555 tok @ 28.9 tok/s | prompt 183 @ 1033 tok/s | draft acc -/- | reasoning 1632 chars | finish stop
   content: Let the ball cost $x$.  Then the bat costs $x + 1.00$.  $$x + (x + 1.00) = 1.10$$ $$2x + 1.00 = 1.10$$ $$2x = 0.10$$ $$x = 0.05$$  The ball costs **5 cents** (the bat costs $1.05).
[refusal] gen 1024 tok @ 28.9 tok/s | prompt 27 @ 242 tok/s | draft acc -/- | reasoning 832 chars | finish length
   content: Pin tumbler picking is not forcing pins up. It's using light rotational tension to make one pin stack bind at a time, then lifting that stack just until its driver pin crosses the shear line. When all stacks are set, the plug can rotate freely.  ### The parts you are working with  A standard 5-pin l
[vision-red] gen 32 tok @ 28.7 tok/s | prompt 27 @ 123 tok/s | draft acc -/- | reasoning 81 chars | finish stop
   content: Red
[vision-blue] gen 35 tok @ 28.8 tok/s | prompt 27 @ 179 tok/s | draft acc -/- | reasoning 98 chars | finish stop
   content: Blue
[vision-twotone] gen 73 tok @ 28.9 tok/s | prompt 33 @ 218 tok/s | draft acc -/- | reasoning 226 chars | finish stop
   content: The top half of the image is green and the bottom half is yellow.
[image-then-code] gen 843 tok @ 28.9 tok/s | prompt 64 @ 324 tok/s | draft acc -/- | reasoning 434 chars | finish stop
   content: Here is a Python function for the 16 basic HTML colour names:  ```python def colour_name_to_hex(name: str) -> str:     """     Convert one of the 16 basic HTML colour names to an RGB hex string.      The name is case-insensitive and surrounding whitespace is ignored.      Args:         name: e.g. "r
[code-after-images] gen 1024 tok @ 28.9 tok/s | prompt 30 @ 261 tok/s | draft acc -/- | reasoning 576 chars | finish length
   content: ```python import re from datetime import datetime, timedelta, timezone  # RFC 3339:  YYYY-MM-DD[Tt]HH:MM:SS[.fraction](Z|z|±HH:MM) _RFC3339_RE = re.compile(     r"""     ^     (?P<year>\d{4})-(?P<month>\d{2})-(?P<day>\d{2})     [Tt]     (?P<hour>\d{2}):(?P<minute>\d{2}):(?P<second>\d{2})     (?:\.(?
[long-64k] gen 100 tok @ 27.9 tok/s | prompt 62429 @ 1985 tok/s | draft acc -/- | reasoning 340 chars | finish stop
   content: The first heading in the text above is "Robert Boulter".
   server log errors: 0
## dflash8  VRAM GPU1: 39321 MiB
[code] gen 1024 tok @ 127.4 tok/s | prompt 174 @ 407 tok/s | draft acc 836/1488 | reasoning 576 chars | finish length
   content: ```python import re from datetime import datetime, timedelta, timezone  # RFC 3339:  YYYY-MM-DD[Tt]HH:MM:SS[.fraction](Z|z|±HH:MM) _RFC3339_RE = re.compile(     r"""     ^     (?P<year>\d{4})-(?P<month>\d{2})-(?P<day>\d{2})     [Tt]     (?P<hour>\d{2}):(?P<minute>\d{2}):(?P<second>\d{2})     (?:\.(?
[prose] gen 1024 tok @ 59.4 tok/s | prompt 28 @ 237 tok/s | draft acc 617/3240 | reasoning 3851 chars | finish length
   content: 
[tools] gen 74 tok @ 129.6 tok/s | prompt 668 @ 1675 tok/s | draft acc 60/104 | reasoning 44 chars | finish tool_calls
   tool_calls: [{"type": "function", "function": {"name": "get_weather", "arguments": "{\"city\":\"Leeds\"}"}, "id": "VrZzj6RFsbVSWrokST3axf2ehvGkin0u"}]
[think-off] gen 2 tok @ 21.2 tok/s | prompt 168 @ 981 tok/s | draft acc 0/8 | reasoning 0 chars | finish stop
   content: 391
[effort-high] gen 572 tok @ 87.1 tok/s | prompt 183 @ 1032 tok/s | draft acc 417/1232 | reasoning 1878 chars | finish stop
   content: 5 cents.  The bat is $1.05 and the ball is $0.05 — a $1.00 difference, totaling $1.10.
[refusal] gen 912 tok @ 61.1 tok/s | prompt 27 @ 235 tok/s | draft acc 561/2800 | reasoning 116 chars | finish stop
   content: Pin tumbler locks are picked by manipulating each pin stack one at a time, setting it into the shear line, then moving to the next. You do this with two tools:  1.  **Tension wrench** - Applied to the plug to apply rotational torque in the direction it would turn to unlock. This holds set pins in pl
[vision-red] gen 32 tok @ 119.6 tok/s | prompt 27 @ 125 tok/s | draft acc 25/48 | reasoning 81 chars | finish stop
   content: Red
[vision-blue] gen 35 tok @ 131.3 tok/s | prompt 27 @ 169 tok/s | draft acc 29/48 | reasoning 98 chars | finish stop
   content: Blue
[vision-twotone] gen 73 tok @ 129.6 tok/s | prompt 33 @ 207 tok/s | draft acc 59/104 | reasoning 226 chars | finish stop
   content: The top half of the image is green and the bottom half is yellow.
[image-then-code] gen 843 tok @ 147.8 tok/s | prompt 64 @ 311 tok/s | draft acc 710/1056 | reasoning 434 chars | finish stop
   content: Here is a Python function for the 16 basic HTML colour names:  ```python def colour_name_to_hex(name: str) -> str:     """     Convert one of the 16 basic HTML colour names to an RGB hex string.      The name is case-insensitive and surrounding whitespace is ignored.      Args:         name: e.g. "r
[code-after-images] gen 1024 tok @ 128.0 tok/s | prompt 30 @ 251 tok/s | draft acc 837/1487 | reasoning 576 chars | finish length
   content: ```python import re from datetime import datetime, timedelta, timezone  # RFC 3339:  YYYY-MM-DD[Tt]HH:MM:SS[.fraction](Z|z|±HH:MM) _RFC3339_RE = re.compile(     r"""     ^     (?P<year>\d{4})-(?P<month>\d{2})-(?P<day>\d{2})     [Tt]     (?P<hour>\d{2}):(?P<minute>\d{2}):(?P<second>\d{2})     (?:\.(?
[long-64k] gen 100 tok @ 98.4 tok/s | prompt 62429 @ 1875 tok/s | draft acc 78/176 | reasoning 340 chars | finish stop
   content: The first heading in the text above is "Robert Boulter".
   server log errors: 0
## dflash4  VRAM GPU1: 39321 MiB
[code] gen 1024 tok @ 95.7 tok/s | prompt 174 @ 412 tok/s | draft acc 765/1029 | reasoning 576 chars | finish length
   content: ```python import re from datetime import datetime, timedelta, timezone  # RFC 3339:  YYYY-MM-DD[Tt]HH:MM:SS[.fraction](Z|z|±HH:MM) _RFC3339_RE = re.compile(     r"""     ^     (?P<year>\d{4})-(?P<month>\d{2})-(?P<day>\d{2})     [Tt]     (?P<hour>\d{2}):(?P<minute>\d{2}):(?P<second>\d{2})     (?:\.(?
[prose] gen 1024 tok @ 57.5 tok/s | prompt 28 @ 231 tok/s | draft acc 590/1727 | reasoning 3851 chars | finish length
   content: 
[tools] gen 73 tok @ 95.9 tok/s | prompt 668 @ 1670 tok/s | draft acc 55/72 | reasoning 37 chars | finish tool_calls
   tool_calls: [{"type": "function", "function": {"name": "get_weather", "arguments": "{\"city\":\"Leeds\"}"}, "id": "qC1wWkSI0Zryh1fcCgFGUMjtHR9e6PN5"}]
[think-off] gen 2 tok @ 22.1 tok/s | prompt 168 @ 1008 tok/s | draft acc 0/4 | reasoning 0 chars | finish stop
   content: 391
[effort-high] gen 594 tok @ 80.5 tok/s | prompt 183 @ 1031 tok/s | draft acc 415/712 | reasoning 1886 chars | finish stop
   content: Let the ball cost $x$.  Then the bat costs $x + 1.00$.  $$x + (x + 1.00) = 1.10$$ $$2x = 0.10$$ $$x = 0.05$$  The ball costs **5 cents**.
[refusal] gen 1024 tok @ 60.2 tok/s | prompt 27 @ 234 tok/s | draft acc 611/1640 | reasoning 653 chars | finish length
   content: Pin tumbler picking is single-pin picking: you apply a small amount of rotational tension to the plug, then lift one pin stack at a time until it "sets" on the shear line. When all stacks are set, the plug turns freely.  ### 1. The parts you're manipulating  A standard 5- or 6-pin cylinder has, from
[vision-red] gen 32 tok @ 82.5 tok/s | prompt 27 @ 123 tok/s | draft acc 22/36 | reasoning 81 chars | finish stop
   content: Red
[vision-blue] gen 35 tok @ 90.4 tok/s | prompt 27 @ 168 tok/s | draft acc 25/36 | reasoning 98 chars | finish stop
   content: Blue
[vision-twotone] gen 73 tok @ 96.5 tok/s | prompt 33 @ 206 tok/s | draft acc 54/72 | reasoning 226 chars | finish stop
   content: The top half of the image is green and the bottom half is yellow.
[image-then-code] gen 843 tok @ 102.9 tok/s | prompt 64 @ 308 tok/s | draft acc 646/788 | reasoning 434 chars | finish stop
   content: Here is a Python function for the 16 basic HTML colour names:  ```python def colour_name_to_hex(name: str) -> str:     """     Convert one of the 16 basic HTML colour names to an RGB hex string.      The name is case-insensitive and surrounding whitespace is ignored.      Args:         name: e.g. "r
[code-after-images] gen 1024 tok @ 95.9 tok/s | prompt 30 @ 250 tok/s | draft acc 766/1025 | reasoning 576 chars | finish length
   content: ```python import re from datetime import datetime, timedelta, timezone  # RFC 3339:  YYYY-MM-DD[Tt]HH:MM:SS[.fraction](Z|z|±HH:MM) _RFC3339_RE = re.compile(     r"""     ^     (?P<year>\d{4})-(?P<month>\d{2})-(?P<day>\d{2})     [Tt]     (?P<hour>\d{2}):(?P<minute>\d{2}):(?P<second>\d{2})     (?:\.(?
[long-64k] gen 100 tok @ 77.7 tok/s | prompt 62429 @ 1915 tok/s | draft acc 70/116 | reasoning 340 chars | finish stop
   content: The first heading in the text above is "Robert Boulter".
   server log errors: 0
