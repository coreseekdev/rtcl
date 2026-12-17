proc gen {} { yield; return done }
                coroutine cor1 gen
                cor1
                catch { rename cor1 {} }
