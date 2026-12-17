oo::class create ::Ko { method m {} { return m } }
                ::Ko create ox
                proc ox {} { return px }
                proc p9 {} { return p9 }
                catch { ::Ko create p9 }
