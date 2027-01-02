# Engines for local models, and the speed test

llama.cpp runs all local models. You can let another engine run a model, and test which one is fastest on your PC. Everything is on the **Local Agents** page.

## The engines

| Engine | Works on | Model files |
| --- | --- | --- |
| llama.cpp | Every PC | The GGUF files you download in Zed |
| Ollama | Every Windows PC | The same GGUF files, without a copy |
| Basalt | RTX 50 and RTX Spark only | Its own file per model, for now only Qwen4-35B-A3B (34 GB) |

- Install them on the **Server** tab. Zed downloads a fixed version from GitHub, checks it, and keeps it in its own folder. An Ollama that you already have is not touched.
- Choose the engine in the **Settings** of a model on the **Models** tab. The server restarts to use it.
- For Basalt, first download its file of the model in the same place.

## Where the model files are

- **Open Model Folder**, at the top of the **Models** tab, opens the folder with downloaded models.
- The folder button on a model shows the file of that model. Models from your own model folder have it too.
- A model downloads to the PC that runs the server. If that is your other PC, the page says so, and you open the folder in Zed on that PC.

## Good to know

- Zed keeps one engine in memory. When a chat needs another engine, it waits until running answers are done, and then switches. That takes as long as loading the model.
- The address, the port and the API key stay the same, also for your other PC. As soon as a model uses another engine, Zed itself listens on that port and passes requests on. Windows can ask once if Zed may use the network. A firewall rule that only names `llama-server.exe` is then not enough.
- Basalt and Ollama only listen on the PC itself.
- Ollama can't use a model that is divided over several files, and it gets no images.
- Ollama uses the chat template inside the model file. If that has no tools, the agent can't read or change files with that model. The speed test tells you.
- Ollama keeps the whole context free for every chat. So with a large context it answers fewer chats at once.

## The speed test

Choose a model, the engines and the tests, and press **Start Test**.

- Every engine gets the same questions, context size and settings. Only one engine is in memory at a time.
- Each test runs three times after one warm-up. The middle result counts. Less than 3% difference counts as the same.
- **Writing** is how fast the answer appears. **Reading** is how fast the model reads your question and files.
- Local models can't answer during the test. If a chat is busy, Zed first asks if it should wait.
- Afterwards, and also when you press **Stop**, the server comes back with the same models.
- The last 30 results are kept in `engines/speed-tests.json` in Zed's data folder. They stay on your PC.

Basalt uses another model file, which is compressed in another way. So look at its answers too, and not only at the speed.
