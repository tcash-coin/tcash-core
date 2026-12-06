// TCASH (CHANGES POOL-12): the stratum client keeps the miner running when the pool drops it or
// refuses it: it reconnects with exponential backoff instead of exiting, and a share submitted
// while disconnected is dropped instead of terminating the process.
#include "libstratum/StratumClient.h"
#include "json/json_spirit_reader.h"
#include "json/json_spirit_utils.h"

#include <chrono>
#include <cstdlib>
#include <iostream>
#include <memory>
#include <thread>

namespace {

void check(bool condition, const std::string& message)
{
    if (!condition) {
        std::cerr << "FAIL: " << message << std::endl;
        std::_Exit(EXIT_FAILURE);
    }
}

// A solver that never finds anything: only the connection is under test.
class IdleSolver : public ISolver
{
public:
    void start() override {}
    void stop() override {}
    std::string getdevinfo() override { return ""; }
    std::string getname() override { return "idle solver"; }
    SolverType GetType() const override { return SolverType::CPU; }
    void solve(const char*, unsigned int, const char*, unsigned int, std::function<bool()> cancel,
        std::function<void(const std::vector<uint32_t>&, size_t, const unsigned char*)>,
        std::function<void()> hashDone) override
    {
        while (!cancel()) std::this_thread::sleep_for(std::chrono::milliseconds(10));
        hashDone();
    }
};

void send(tcp::socket& socket, const std::string& message)
{
    boost::asio::write(socket, boost::asio::buffer(message + "\n"));
}

std::string receiveMethod(tcp::socket& socket, boost::asio::streambuf& buffer)
{
    boost::asio::read_until(socket, buffer, "\n");
    std::istream input(&buffer);
    std::string line;
    std::getline(input, line);
    Value parsed;
    check(json_spirit::read(line, parsed) && parsed.type() == obj_type, "invalid client JSON: " + line);
    return find_value(parsed.get_obj(), "method").get_str();
}

// Accepts the next connection, waiting at most `seconds`.
bool acceptWithin(boost::asio::io_context& io, tcp::acceptor& pool, tcp::socket& socket, int seconds)
{
    pool.non_blocking(true);
    const auto until = std::chrono::steady_clock::now() + std::chrono::seconds(seconds);
    while (std::chrono::steady_clock::now() < until) {
        boost::system::error_code error;
        pool.accept(socket, error);
        if (!error) {
            socket.non_blocking(false);
            return true;
        }
        std::this_thread::sleep_for(std::chrono::milliseconds(10));
    }
    return false;
}

// subscribe -> authorize (answered with `authorized`) [-> extranonce.subscribe].
void handshake(tcp::socket& socket, bool authorized)
{
    boost::asio::streambuf buffer;
    check(receiveMethod(socket, buffer) == "mining.subscribe", "expected mining.subscribe");
    send(socket, "{\"id\":1,\"result\":[[],\"00000000\"],\"error\":null}");
    check(receiveMethod(socket, buffer) == "mining.authorize", "expected mining.authorize");
    send(socket, std::string("{\"id\":2,\"result\":") + (authorized ? "true" : "false") + ",\"error\":null}");
    if (authorized)
        check(receiveMethod(socket, buffer) == "mining.extranonce.subscribe", "expected extranonce.subscribe");
}

} // namespace

int main()
{
    try {
        auto io = std::make_shared<boost::asio::io_context>();
        tcp::acceptor pool(*io, tcp::endpoint(boost::asio::ip::address_v4::loopback(), 0));
        IdleSolver solver;
        ZcashMiner miner({&solver});
        ZcashStratumClient client(io, &miner, "127.0.0.1",
            std::to_string(pool.local_endpoint().port()), "worker", "password", 0, 0);
        const auto initial = std::chrono::milliseconds(200);
        client.setReconnectDelays(initial, std::chrono::milliseconds(800));

        // 1. Connected and authorized; then the pool drops the connection.
        {
            tcp::socket socket(*io);
            check(acceptWithin(*io, pool, socket, 5), "no first connection");
            handshake(socket, true);
            check(client.nextReconnectDelay() == initial, "authorization resets the backoff");
        }
        // The socket is closed here: the pool dropped the miner.
        std::this_thread::sleep_for(std::chrono::milliseconds(50));
        check(client.isRunning(), "the miner stopped when the pool dropped it");

        // 2. A share found while disconnected is dropped, not a crash.
        EquihashSolution share(uint256(), std::vector<unsigned char>(1344), "01000000", 4);
        check(!client.submit(&share, "job"), "a share submitted while disconnected must be dropped");

        // 3. It reconnects; the pool refuses the worker this time. Upstream exited with status 0.
        auto refused = std::chrono::steady_clock::now();
        {
            tcp::socket socket(*io);
            check(acceptWithin(*io, pool, socket, 5), "no reconnection after the drop");
            handshake(socket, false);
            refused = std::chrono::steady_clock::now();
            std::this_thread::sleep_for(std::chrono::milliseconds(50));
            check(client.isRunning(), "the miner stopped when the pool refused the worker");
        }

        // 4. It tries again after a longer wait (backoff) and is accepted.
        {
            tcp::socket socket(*io);
            check(acceptWithin(*io, pool, socket, 5), "no reconnection after the refusal");
            const auto waited = std::chrono::steady_clock::now() - refused;
            check(waited >= initial, "reconnected without waiting");
            handshake(socket, true);
            std::this_thread::sleep_for(std::chrono::milliseconds(50));
            check(client.isRunning(), "the miner is running after reconnecting");
            check(client.nextReconnectDelay() == initial, "authorization resets the backoff");
        }

        std::cout << "PASS: reconnects after a drop and a refusal, with backoff; no exit" << std::endl;
        // Reader and worker threads are intentionally still live; shutdown is not under test.
        std::_Exit(EXIT_SUCCESS);
    } catch (const std::exception& error) {
        check(false, error.what());
    }
}
