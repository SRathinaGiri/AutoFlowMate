When fun becomes serious

I started this as a fun project to automate small, repetitive and frankly boring tasks on a Windows desktop.

Many of these tasks could be automated with Python scripts. But I was thinking about people who do not know Python, do not want to learn programming, and may not want to depend on a coding agent every time they need a small automation.

There are already many RPA tools. But the simplest ones were either too limited or commercial, and many free alternatives were cloud-dependent, developer-oriented, or hard for non-programmers to approach.

So I decided to reinvent the wheel, or at least build my own version of it.

I started a Windows RPA tool in Rust as an experiment with Claude. I would request a feature, and Claude would often return something far more extensive than I had imagined. I then asked ChatGPT and Gemini to audit the work. What followed was almost a logical argument between AI systems: critical reviews, bug discoveries, security concerns, corrections and new ideas.

None of it was accepted blindly. Every bug found got a regression test, and automated checks now cover formatting, compilation, tests, documentation, licences and packaging.

Within a week, it had grown far beyond what I imagined. I named it AutoFlowMate: read it as "AutoFlow Mate" or "Automate Flow".

Like my other projects, it is free and open source under the MIT licence. It is built in Rust and stays portable: the Studio program is under 50 MB.

What makes it different is the combination:
• A native Windows app: no Python, no account, no cloud, no server
• Readable JSON flows you can version-control
• A visual flowchart editor and a macro-style recorder
• Plugins for Claude, Gemini and Antigravity, so AI can write flows you can still inspect
• An Indian back-office focus: Tally, GST, Excel, PDFs, e-mail
• Studio in 17 languages: English, Tamil, Hindi, Telugu, Kannada, Malayalam, Marathi, Bengali, Gujarati, Spanish, French, German, Portuguese, Chinese, Japanese, Russian and Indonesian
• Offline OCR, document redaction and reversible pseudonymisation (beta)
• Safety first: dry runs, fail-safe screen corners, an abort hotkey, passwords kept in Windows Credential Manager

Who is it for? Indian SMEs, CA offices and back-office teams; Windows power users; small IT teams; learners and open-source contributors.

It is not trying to replace Power Automate or UiPath for large enterprises. It is a small, transparent, local-first tool for individual PCs and small teams. The privacy features are beta and need a human spot-check.

AutoFlowMate v0.4 is still young. Try it, tell me what breaks, or help polish the translations: native speakers are very welcome.

srathinagiri.github.io/AutoFlowMate
github.com/SRathinaGiri/AutoFlowMate

That is the point where fun became serious.

#RPA #Automation #OpenSource #Rust #Tally #GST #DPDP
