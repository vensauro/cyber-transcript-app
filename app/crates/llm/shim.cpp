// What the app needs of llama.cpp, in four functions. Exceptions stay on this side.
#include "llama.h"

#include <algorithm>
#include <cstring>
#include <string>
#include <thread>
#include <vector>

struct ct_llm {
    llama_model *            model = nullptr;
    llama_context *          ctx   = nullptr;
    llama_batch              batch = llama_batch_init(32, 0, 1);
    std::vector<llama_token> kept; // what the context remembers
    bool                     gemma = false;

    ~ct_llm() {
        llama_batch_free(batch);
        if (ctx) llama_free(ctx);
        if (model) llama_model_free(model);
    }
};

static std::string last_error;

static void on_log(ggml_log_level level, const char * text, void *) {
    if (level == GGML_LOG_LEVEL_ERROR) last_error = text;
}

static void say(char * out, size_t cap, const std::string & s) {
    size_t n = std::min(cap - 1, s.size());
    memcpy(out, s.data(), n);
    out[n] = 0;
}

static std::vector<llama_token> tokens(const llama_vocab * v, const std::string & s, bool special) {
    std::vector<llama_token> t(s.size() + 8);
    int n = llama_tokenize(v, s.data(), (int) s.size(), t.data(), (int) t.size(), false, special);
    t.resize(std::max(n, 0));
    return t;
}

typedef bool (*ct_go)(void *);

extern "C" ct_llm * ct_llm_load(const char * path, bool gpu, uint32_t room, ct_go go, void * user, char * err, size_t cap) {
    try {
        llama_log_set(on_log, nullptr);
        last_error.clear();
        llama_backend_init();
        struct both { ct_go go; void * user; } b{ go, user };
        ct_llm * h = new ct_llm;
        struct guard { ct_llm *& h; ~guard() { delete h; } } g{ h };
        auto m = llama_model_default_params();
        m.n_gpu_layers = gpu ? 999 : 0;
        ggml_backend_dev_t none[] = { nullptr };
        if (!gpu) m.devices = none;
        m.progress_callback_user_data = &b;
        m.progress_callback = [](float, void * u) { auto b = (both *) u; return b->go(b->user); };
        h->model = llama_model_load_from_file(path, m);
        if (!h->model) return say(err, cap, last_error.empty() ? "could not load the model" : last_error), nullptr;
        auto c = llama_context_default_params();
        c.n_ctx = room;
        c.n_batch = c.n_ubatch = 512;
        c.n_threads = c.n_threads_batch = std::max(1u, std::min(8u, std::thread::hardware_concurrency() / 2));
        c.swa_full = true; // so the shared start of two questions can be kept
        h->ctx = llama_init_from_model(h->model, c);
        if (!h->ctx) return say(err, cap, last_error.empty() ? "not enough memory" : last_error), nullptr;
        char arch[64] = {};
        llama_model_meta_val_str(h->model, "general.architecture", arch, sizeof arch);
        h->gemma = !strncmp(arch, "gemma4", 6);
        ct_llm * done = h;
        h = nullptr;
        return done;
    } catch (const std::exception & e) {
        say(err, cap, e.what());
    } catch (...) {
        say(err, cap, "the model failed");
    }
    return nullptr;
}

// 0: answered, 1: stopped, -1: failed (the reason is in out).
extern "C" int ct_llm_ask(ct_llm * h, const char * system, const char * user, int most, ct_go go, void * data, char * out, size_t cap) {
    try {
        last_error.clear();
        const llama_vocab * v = llama_model_get_vocab(h->model);
        // Only the frame may hold special tokens: a transcript cannot end its turn by itself.
        const char * open  = h->gemma ? "<|turn>" : "<|im_start|>";
        const char * close = h->gemma ? "<turn|>\n" : "<|im_end|>\n";
        std::vector<llama_token> all;
        auto add = [&](const std::string & s, bool special) {
            auto t = tokens(v, s, special);
            all.insert(all.end(), t.begin(), t.end());
        };
        add(std::string(h->gemma ? "<bos>" : "") + open + "system\n", true);
        add(system, false);
        add(std::string(close) + open + "user\n", true);
        add(user, false);
        add(std::string(close) + open + (h->gemma ? "model\n" : "assistant\n"), true);
        if ((int) all.size() + most > (int) llama_n_ctx(h->ctx)) return say(out, cap, "the text is too long for the model"), -1;

        // Keep the start that both questions share.
        size_t same = 0;
        while (same < h->kept.size() && same + 1 < all.size() && h->kept[same] == all[same]) same++;
        auto memory = llama_get_memory(h->ctx);
        if (!llama_memory_seq_rm(memory, 0, (llama_pos) same, -1)) {
            llama_memory_clear(memory, true);
            same = 0;
        }
        h->kept.resize(same);
        auto feed = [&](llama_token * t, int n) {
            int r = llama_decode(h->ctx, llama_batch_get_one(t, n));
            if (r == 0) h->kept.insert(h->kept.end(), t, t + n);
            return r == 0;
        };
        auto fail = [&] {
            llama_memory_clear(memory, true);
            h->kept.clear();
            say(out, cap, last_error.empty() ? "the model failed" : last_error);
            return -1;
        };
        for (size_t at = same; at < all.size(); at += 512) {
            if (!go(data)) return 1;
            if (!feed(all.data() + at, (int) std::min<size_t>(512, all.size() - at))) return fail();
        }
        // Always the likeliest token.
        auto best = [&](int at) {
            const float * p = llama_get_logits_ith(h->ctx, at);
            return (llama_token) (std::max_element(p, p + llama_vocab_n_tokens(v)) - p);
        };
        // An answer often repeats the question. So the tokens that followed the same three there are tried
        // together, and those that are not what the model says are taken back: the answer is the same, sooner.
        const int ahead = 16;
        std::vector<llama_token> told(all);
        size_t from = 0; // where in the question the answer goes on, 0 when it does not
        auto follow = [&](llama_token t) {
            if (from && from < all.size() && all[from] == t) return from + 1;
            size_t n = told.size();
            for (size_t i = all.size(); i-- > 2;)
                if (all[i] == told[n - 1] && all[i - 1] == told[n - 2] && all[i - 2] == told[n - 3]) return i + 1;
            return (size_t) 0;
        };
        std::string said;
        llama_token t = best(-1);
        for (int made = 0; made < most;) {
            if (!go(data)) return 1;
            std::vector<llama_token> next;
            bool over = false;
            // Takes a token as said. False when the answer ends with it.
            auto take = [&](llama_token x) {
                if (llama_vocab_is_eog(v, x) || made >= most) return over = true, false;
                char piece[256];
                int n = llama_token_to_piece(v, x, piece, sizeof piece, 0, false);
                if (n > 0) said.append(piece, n);
                made++;
                told.push_back(x);
                from = follow(x);
                return true;
            };
            if (!take(t)) break;
            next.push_back(t);
            for (size_t i = from; i && i < all.size() && (int) next.size() <= ahead && !llama_vocab_is_control(v, all[i]); i++) next.push_back(all[i]);
            const llama_pos start = (llama_pos) h->kept.size();
            if (start + (llama_pos) next.size() > (llama_pos) llama_n_ctx(h->ctx)) next.resize(1);
            for (size_t i = 0; i < next.size(); i++) {
                h->batch.token[i] = next[i];
                h->batch.pos[i] = start + (llama_pos) i;
                h->batch.n_seq_id[i] = 1;
                h->batch.seq_id[i][0] = 0;
                h->batch.logits[i] = 1;
            }
            h->batch.n_tokens = (int) next.size();
            if (llama_decode(h->ctx, h->batch)) return fail();
            size_t right = 1;
            for (;; right++) {
                t = best((int) right - 1);
                if (right == next.size() || t != next[right] || !take(t)) break;
            }
            h->kept.insert(h->kept.end(), next.begin(), next.begin() + right);
            if (right < next.size() && !llama_memory_seq_rm(memory, 0, start + (llama_pos) right, -1)) return fail();
            if (over) break;
        }
        say(out, cap, said);
        return 0;
    } catch (const std::exception & e) {
        say(out, cap, e.what());
    } catch (...) {
        say(out, cap, "the model failed");
    }
    h->kept.clear();
    try { llama_memory_clear(llama_get_memory(h->ctx), true); } catch (...) {}
    return -1;
}

extern "C" void ct_llm_free(ct_llm * h) {
    try { delete h; } catch (...) {}
}
